mod editar;
mod mcp;
mod ocr;
mod pdf;
mod settings;
pub mod store;
mod tesseract;

use iurefficient_connect::tr;
use iurefficient_connect::{
    agents, api, lang,
    rest::{Login, Session, SessionExport},
    secrets,
    webdav::{self, WebDav},
    Account,
};
use serde::{Deserialize, Serialize};
use settings::Settings;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

const APP_NAME: &str = "IureOCR";

pub struct AppState {
    settings_path: PathBuf,
    settings: Arc<Mutex<Settings>>,
    resource_dir: Option<PathBuf>,
    /// Trabajos en curso: id → señal de cancelación.
    jobs: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Hilo que ejecuta los OCR de uno en uno (pdfium sólo se inicializa una vez por proceso).
    ocr: ocr::Worker,
    iure_session: tokio::sync::Mutex<Option<Arc<Session>>>,
}

// ---------------------------------------------------------------------------
// Registro en archivo (en Windows y en los lanzadores nadie ve stderr)
// ---------------------------------------------------------------------------
static LOG_PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

struct LogTee(std::fs::File);

impl std::io::Write for LogTee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        self.0.write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        self.0.flush()
    }
}

/// `file` es el nombre del registro: la ventana y el servidor MCP pueden correr a la vez
/// y cada uno rota el suyo.
fn init_logging(file: &str) {
    let env = env_logger::Env::default().default_filter_or("info");
    let mut builder = env_logger::Builder::from_env(env);
    let file = dirs::data_dir()
        .map(|d| d.join("com.iurefficient.iureocr").join("logs"))
        .and_then(|dir| {
            std::fs::create_dir_all(&dir).ok()?;
            let log = dir.join(format!("{file}.log"));
            let _ = std::fs::rename(&log, dir.join(format!("{file}.prev.log")));
            std::fs::File::create(&log).ok().map(|f| (log, f))
        });
    match file {
        Some((log, f)) => {
            builder.target(env_logger::Target::Pipe(Box::new(LogTee(f))));
            let _ = LOG_PATH.set(Some(log));
        }
        None => {
            let _ = LOG_PATH.set(None);
        }
    }
    builder.init();
    std::panic::set_hook(Box::new(|info| {
        log::error!("la aplicación se cerró por un error interno: {info}");
    }));
    log::info!(
        "{APP_NAME} {} ({} {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
}

// ---------------------------------------------------------------------------
// Ajustes y sistema
// ---------------------------------------------------------------------------
#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn set_settings(state: State<'_, AppState>, settings: Settings) -> Result<Settings, String> {
    let mut s = settings;
    if s.languages.trim().is_empty() {
        s.languages = "spa+eng".into();
    }
    s.dpi = s.dpi.clamp(72, 600);
    s.jpeg_quality = s.jpeg_quality.clamp(30, 100);
    let acc_ok = Account::new(&s.iure_domain, &s.iure_email).ok();
    if let Some(acc) = acc_ok {
        // La contraseña WebDAV escrita a mano va al llavero compartido; vacía = se borra.
        if s.iure_app_password.trim().is_empty() {
            let _ = secrets::borrar(&acc, secrets::Kind::WebDav);
        } else if secrets::guardar(&acc, secrets::Kind::WebDav, s.iure_app_password.trim()).is_ok()
        {
            s.iure_app_password.clear();
        }
    }
    if s.ui_language.trim().is_empty() {
        s.ui_language = "auto".into();
    }
    s.save(&state.settings_path).map_err(|e| e.to_string())?;
    lang::set(lang::resolve(&s.ui_language));
    *state.settings.lock().unwrap() = s.clone();
    Ok(s)
}

/// Idioma de la interfaz ya resuelto ("en" | "es"): con "auto", el del sistema.
#[tauri::command]
fn ui_language() -> &'static str {
    lang::current().code()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemInfo {
    version: &'static str,
    platform: &'static str,
    tesseract: Option<tesseract::Tesseract>,
    tesseract_error: Option<String>,
    pdfium_bundled: bool,
    settings_path: String,
    log_path: Option<String>,
    update_target: String,
    /// Instalada desde Microsoft Store: la actualiza la Store, no la app.
    store: bool,
    supported_extensions: &'static [&'static str],
}

fn pdfium_dir(state: &AppState) -> Option<PathBuf> {
    pdfium_dir_in(state.resource_dir.as_deref())
}

/// La pdfium empaquetada dentro de `resource_dir`, si existe.
fn pdfium_dir_in(resource_dir: Option<&Path>) -> Option<PathBuf> {
    let d = resource_dir?.join("resources").join("pdfium");
    if d.is_dir() {
        Some(d)
    } else {
        None
    }
}

/// Dónde deja el OCR sus resultados: la carpeta elegida en Ajustes o junto al original.
fn output_dir_for(settings: &Settings, input: &Path) -> PathBuf {
    match settings.output_mode.as_str() {
        "custom" => settings
            .output_dir
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
        _ => None,
    }
    .or_else(|| input.parent().map(Path::to_path_buf))
    .unwrap_or_else(|| PathBuf::from("."))
}

#[tauri::command]
fn system_info(state: State<'_, AppState>) -> SystemInfo {
    let (tesseract, tesseract_error) = match tesseract::locate(state.resource_dir.as_deref()) {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(e.to_string())),
    };
    SystemInfo {
        version: env!("CARGO_PKG_VERSION"),
        platform: std::env::consts::OS,
        tesseract,
        tesseract_error,
        pdfium_bundled: pdfium_dir(&state).is_some(),
        settings_path: state.settings_path.to_string_lossy().into_owned(),
        log_path: LOG_PATH
            .get()
            .and_then(|p| p.as_ref())
            .map(|p| p.to_string_lossy().into_owned()),
        update_target: format!(
            "{}-{}",
            if std::env::consts::OS == "macos" {
                "darwin"
            } else {
                std::env::consts::OS
            },
            std::env::consts::ARCH
        ),
        store: store::from_store(),
        supported_extensions: ocr::SUPPORTED_EXTENSIONS,
    }
}

#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[tauri::command]
fn read_text_file(path: String, max_chars: Option<usize>) -> Result<String, String> {
    let t = std::fs::read_to_string(&path)
        .map_err(|e| tr!("Could not read {path}: {e}", "No se pudo leer {path}: {e}"))?;
    Ok(match max_chars {
        Some(n) if t.chars().count() > n => t.chars().take(n).collect::<String>() + "\n…",
        _ => t,
    })
}

#[tauri::command]
fn file_size(path: String) -> Result<u64, String> {
    std::fs::metadata(&path)
        .map(|m| m.len())
        .map_err(|e| e.to_string())
}

/// Argumentos con los que se abrió la app (rutas de archivo o enlaces `iureocr://`).
#[tauri::command]
fn launch_args() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect()
}

// ---------------------------------------------------------------------------
// OCR
// ---------------------------------------------------------------------------
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct OcrProgress {
    job_id: String,
    stage: String,
    current: usize,
    total: usize,
}

#[tauri::command]
async fn ocr_start(
    app: AppHandle,
    state: State<'_, AppState>,
    job_id: String,
    path: String,
    force: bool,
) -> Result<ocr::Outcome, String> {
    let settings = state.settings.lock().unwrap().clone();
    let input = PathBuf::from(&path);
    let output_dir = output_dir_for(&settings, &input);
    log::info!("OCR inicio: {path} (forzar={force})");
    let tess = tesseract::locate(state.resource_dir.as_deref()).map_err(|e| e.to_string())?;
    let pdfium = pdfium_dir(&state);
    let cancel = Arc::new(AtomicBool::new(false));
    state
        .jobs
        .lock()
        .unwrap()
        .insert(job_id.clone(), cancel.clone());
    let req = ocr::Request {
        job_id: job_id.clone(),
        input,
        languages: settings.languages.clone(),
        dpi: settings.dpi,
        jpeg_quality: settings.jpeg_quality,
        output_dir,
        suffix: settings.suffix.clone(),
        force,
    };
    let app2 = app.clone();
    let jid = job_id.clone();
    let progress = Box::new(move |stage: &str, current: usize, total: usize| {
        let _ = app2.emit(
            "ocr-progress",
            OcrProgress {
                job_id: jid.clone(),
                stage: stage.into(),
                current,
                total,
            },
        );
    });
    let result = state.ocr.submit(req, tess, pdfium, progress, cancel).await;
    state.jobs.lock().unwrap().remove(&job_id);
    match &result {
        Ok(o) => log::info!(
            "OCR {}: {} páginas, {} caracteres, {:.1}s{}",
            path,
            o.pages,
            o.chars,
            o.elapsed_secs,
            if o.skipped {
                " (omitido: ya tenía texto)"
            } else {
                ""
            }
        ),
        Err(e) => log::warn!("OCR {}: {e:#}", path),
    }
    result.map_err(|e| format!("{e:#}"))
}

// ---------------------------------------------------------------------------
// Páginas: recuento, miniaturas y edición básica
// ---------------------------------------------------------------------------
fn is_pdf_path(p: &str) -> bool {
    p.to_ascii_lowercase().ends_with(".pdf")
}

#[tauri::command]
async fn pdf_page_count(state: State<'_, AppState>, path: String) -> Result<usize, String> {
    if !is_pdf_path(&path) {
        return Ok(1);
    }
    let dir = pdfium_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let pdfium = ocr::pdfium(dir.as_deref())?;
        pdf::page_count(pdfium, Path::new(&path))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

/// Tamaño (ancho, alto) de cada página: puntos en un PDF, píxeles en una imagen.
#[tauri::command]
async fn pdf_page_sizes(
    state: State<'_, AppState>,
    path: String,
) -> Result<Vec<(f32, f32)>, String> {
    let dir = pdfium_dir(&state);
    tauri::async_runtime::spawn_blocking(move || {
        if !is_pdf_path(&path) {
            return pdf::image_size(Path::new(&path));
        }
        let pdfium = ocr::pdfium(dir.as_deref())?;
        pdf::page_sizes(pdfium, Path::new(&path))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

/// Miniaturas (data URL JPEG) de las páginas `indices` (0-based). Para una imagen, una sola.
#[tauri::command]
async fn pdf_thumbnails(
    state: State<'_, AppState>,
    path: String,
    indices: Vec<usize>,
    width: u32,
) -> Result<Vec<String>, String> {
    let dir = pdfium_dir(&state);
    let width = width.clamp(40, 2400);
    log::debug!("miniaturas: {path} páginas {indices:?} a {width}px");
    tauri::async_runtime::spawn_blocking(move || {
        if !is_pdf_path(&path) {
            return pdf::image_thumbnail(Path::new(&path), width).map(|t| vec![t]);
        }
        let pdfium = ocr::pdfium(dir.as_deref())?;
        pdf::thumbnails(pdfium, Path::new(&path), &indices, width)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PdfEditResult {
    path: String,
    pages: usize,
}

/// Ejecuta un paso de edición sobre la sesión `session` (ver `pdf::session_start`).
async fn session_edit<T: Send + 'static>(
    session: String,
    f: impl FnOnce(&Path, &Path) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = Path::new(&session);
        let step = pdf::session_step(session)?;
        let r = f(session, &step)?;
        pdf::session_commit(&step, session)?;
        Ok(r)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e: anyhow::Error| format!("{e:#}"))
}

/// Abre una sesión de edición sobre una copia temporal de `path`.
#[tauri::command]
async fn pdf_session_start(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        pdf::session_start(Path::new(&path)).map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

/// Guarda la sesión como copia o encima del original (`replace`); devuelve la ruta.
#[tauri::command]
async fn pdf_session_save(
    session: String,
    original: String,
    replace: bool,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let out = pdf::session_save(Path::new(&session), Path::new(&original), replace)?;
        log::info!(
            "PDF editado guardado en {} (reemplazar={replace})",
            out.display()
        );
        Ok(out.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e: anyhow::Error| format!("{e:#}"))
}

#[tauri::command]
fn pdf_session_discard(session: String) -> Result<(), String> {
    pdf::session_discard(Path::new(&session)).map_err(|e| format!("{e:#}"))
}

/// Edición de páginas en la sesión: `op` = "delete" | "keep" | "rotate" | "reorder";
/// `pages` 1-based (en "reorder", todas las páginas en el orden nuevo).
#[tauri::command]
async fn pdf_edit_pages(
    session: String,
    op: String,
    pages: Vec<u32>,
    degrees: Option<i64>,
) -> Result<PdfEditResult, String> {
    session_edit(session, move |input, out| {
        let t = std::time::Instant::now();
        let (_, n) = pdf::edit(input, &op, &pages, degrees, Some(out))?;
        log::info!(
            "PDF {op} en sesión {} ({n} páginas, {:?})",
            input.display(),
            t.elapsed()
        );
        Ok(PdfEditResult {
            path: input.to_string_lossy().into_owned(),
            pages: n,
        })
    })
    .await
}

/// Testado en la sesión: quita definitivamente lo que hay bajo las zonas (PdfCraft).
#[tauri::command]
async fn pdf_redact(
    session: String,
    areas: Vec<editar::RedactArea>,
) -> Result<editar::RedactResult, String> {
    session_edit(session, move |input, out| {
        let t = std::time::Instant::now();
        let mut r = editar::redact(input, &areas, out)?;
        r.path = input.to_string_lossy().into_owned();
        log::info!(
            "PDF testado en sesión ({} zonas, {} caracteres, {} imágenes, {:?})",
            r.areas,
            r.glyphs,
            r.images,
            t.elapsed()
        );
        Ok(r)
    })
    .await
}

/// Numeración Bates de todas las páginas, en la sesión (PdfCraft).
#[tauri::command]
async fn pdf_bates(
    session: String,
    options: editar::BatesOptions,
) -> Result<editar::BatesResult, String> {
    session_edit(session, move |input, out| {
        let mut r = editar::bates(input, &options, out)?;
        r.path = input.to_string_lossy().into_owned();
        log::info!("PDF Bates en sesión ({}–{})", r.first, r.last);
        Ok(r)
    })
    .await
}

#[tauri::command]
fn ocr_cancel(state: State<'_, AppState>, job_id: String) {
    if let Some(c) = state.jobs.lock().unwrap().get(&job_id) {
        c.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Iurefficient: cuenta compartida, sesión REST y WebDAV (vía iurefficient-connect)
// ---------------------------------------------------------------------------
fn iure_user_agent() -> String {
    iurefficient_connect::user_agent(APP_NAME, env!("CARGO_PKG_VERSION"))
}

fn iure_account(state: &AppState) -> Result<Account, String> {
    let s = state.settings.lock().unwrap().clone();
    Account::new(&s.iure_domain, &s.iure_email).map_err(|e| e.to_string())
}

fn iure_webdav(state: &AppState) -> Result<WebDav, String> {
    let s = state.settings.lock().unwrap().clone();
    let acc = Account::new(&s.iure_domain, &s.iure_email).map_err(|e| e.to_string())?;
    let password = match secrets::leer(&acc, secrets::Kind::WebDav) {
        Ok(Some(p)) => p,
        _ => s.iure_app_password.clone(),
    };
    if password.trim().is_empty() {
        return Err(tr!(
            "No WebDAV app password: sign in or enter one in Settings",
            "No hay contraseña de aplicación WebDAV: inicia sesión o escríbela en Ajustes"
        ));
    }
    WebDav::new(acc, &password, &iure_user_agent()).map_err(|e| e.to_string())
}

fn persist_session(acc: &Account, sess: &Session) {
    if let Ok(json) = serde_json::to_string(&sess.export()) {
        let _ = secrets::guardar(acc, secrets::Kind::Session, &json);
    }
}

async fn iure_session(state: &AppState) -> Result<Arc<Session>, String> {
    if let Some(s) = state.iure_session.lock().await.as_ref() {
        return Ok(s.clone());
    }
    let acc = iure_account(state)?;
    let saved = secrets::leer(&acc, secrets::Kind::Session)
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str::<SessionExport>(&j).ok())
        .ok_or_else(|| {
            tr!(
                "Sign in to Iurefficient from Settings",
                "Inicia sesión en Iurefficient desde Ajustes"
            )
        })?;
    let sess = Session::new(acc.clone(), &iure_user_agent()).map_err(|e| e.to_string())?;
    sess.import(&saved).await.map_err(|e| format!("{e:#}"))?;
    persist_session(&acc, &sess);
    let sess = Arc::new(sess);
    *state.iure_session.lock().await = Some(sess.clone());
    Ok(sess)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureLoginResult {
    logged_in: bool,
    requires_totp: bool,
    totp_token: Option<String>,
    name: Option<String>,
}

fn display_name(u: &iurefficient_connect::rest::User) -> Option<String> {
    u.name
        .clone()
        .or_else(|| {
            u.extra
                .get("full_name")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .filter(|n| !n.trim().is_empty())
}

#[tauri::command]
async fn iure_login(
    state: State<'_, AppState>,
    password: String,
    totp_code: Option<String>,
    totp_token: Option<String>,
) -> Result<IureLoginResult, String> {
    let acc = iure_account(&state)?;
    let sess = Session::new(acc.clone(), &iure_user_agent()).map_err(|e| e.to_string())?;
    let user = match (totp_token, totp_code) {
        (Some(t), Some(code)) if !t.is_empty() => sess
            .verify_totp(&t, &code)
            .await
            .map_err(|e| format!("{e:#}"))?,
        _ => match sess.login(&password).await.map_err(|e| format!("{e:#}"))? {
            Login::Ok(u) => u,
            Login::TotpRequired { totp_token } => {
                return Ok(IureLoginResult {
                    logged_in: false,
                    requires_totp: true,
                    totp_token: Some(totp_token),
                    name: None,
                });
            }
        },
    };
    persist_session(&acc, &sess);
    let _ = iurefficient_connect::account::set_active(&acc, APP_NAME);
    *state.iure_session.lock().await = Some(Arc::new(sess));
    let name = display_name(&user).or(Some(user.email.clone()));
    Ok(IureLoginResult {
        logged_in: true,
        requires_totp: false,
        totp_token: None,
        name,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureSessionStatus {
    logged_in: bool,
    name: Option<String>,
    email: Option<String>,
    terminology: Option<api::Terminology>,
    error: Option<String>,
}

#[tauri::command]
async fn iure_session_status(state: State<'_, AppState>) -> Result<IureSessionStatus, String> {
    let off = |error: Option<String>| IureSessionStatus {
        logged_in: false,
        name: None,
        email: None,
        terminology: None,
        error,
    };
    let sess = match iure_session(&state).await {
        Ok(s) => s,
        Err(e) => return Ok(off(Some(e))),
    };
    match sess.me().await {
        Ok(u) => {
            let terminology = api::terminology(&sess).await.ok();
            Ok(IureSessionStatus {
                logged_in: true,
                name: display_name(&u),
                email: Some(u.email),
                terminology,
                error: None,
            })
        }
        Err(e) => {
            *state.iure_session.lock().await = None;
            Ok(off(Some(format!("{e:#}"))))
        }
    }
}

#[tauri::command]
async fn iure_logout(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(s) = state.iure_session.lock().await.take() {
        let _ = s.logout().await;
    }
    if let Ok(acc) = iure_account(&state) {
        let _ = secrets::borrar(&acc, secrets::Kind::Session);
        let _ = iurefficient_connect::account::clear_active(&acc);
    }
    Ok(())
}

fn hostname_label() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|h| h.trim().to_string())
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| tr!("this computer", "este equipo"))
}

/// Garantiza una contraseña de aplicación WebDAV en el llavero (la crea con la sesión).
#[tauri::command]
async fn iure_ensure_webdav_password(state: State<'_, AppState>) -> Result<bool, String> {
    let acc = iure_account(&state)?;
    if secrets::leer(&acc, secrets::Kind::WebDav)
        .ok()
        .flatten()
        .filter(|p| !p.trim().is_empty())
        .is_some()
    {
        return Ok(false);
    }
    let sess = iure_session(&state).await?;
    let created = api::create_webdav_token(
        &sess,
        &tr!("{APP_NAME} on {}", "{APP_NAME} en {}", hostname_label()),
        None,
    )
    .await
    .map_err(|e| format!("{e:#}"))?;
    if secrets::guardar(&acc, secrets::Kind::WebDav, &created.secret).is_err() {
        let mut s = state.settings.lock().unwrap();
        s.iure_app_password = created.secret;
        let _ = s.save(&state.settings_path);
    }
    Ok(true)
}

#[tauri::command]
async fn iure_test_connection(
    state: State<'_, AppState>,
) -> Result<webdav::ConnectionInfo, String> {
    let dav = iure_webdav(&state)?;
    dav.test_connection().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn iure_list(state: State<'_, AppState>, folder: String) -> Result<webdav::Listing, String> {
    let dav = iure_webdav(&state)?;
    dav.list(&folder).await.map_err(|e| format!("{e:#}"))
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct IureUploadProgress {
    job_id: String,
    file_name: String,
    index: usize,
    total_files: usize,
    sent: u64,
    total: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureUploadResult {
    /// Carpeta WebDAV o título del proyecto.
    target: String,
    web_url: String,
    file_names: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureUploadRequest {
    job_id: String,
    /// "folder" (WebDAV) o "case" (API REST).
    mode: String,
    /// Carpeta WebDAV, o id del proyecto (None = sin proyecto).
    folder: Option<String>,
    case_id: Option<String>,
    case_title: Option<String>,
    files: Vec<String>,
}

#[tauri::command]
async fn iure_upload(
    app: AppHandle,
    state: State<'_, AppState>,
    request: IureUploadRequest,
) -> Result<IureUploadResult, String> {
    let total_files = request.files.len();
    let mut names = Vec::new();
    if request.mode == "case" {
        let sess = iure_session(&state).await?;
        for (index, f) in request.files.iter().enumerate() {
            let local = PathBuf::from(f);
            let name = local
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let file_name = webdav::fallback_name(&name).unwrap_or(name);
            let _ = app.emit(
                "iure-upload-progress",
                IureUploadProgress {
                    job_id: request.job_id.clone(),
                    file_name: file_name.clone(),
                    index,
                    total_files,
                    sent: 0,
                    total: 0,
                },
            );
            let opts = api::UploadOptions {
                case_id: request.case_id.clone(),
                file_name: Some(file_name.clone()),
                document_type: Some("other".into()),
                tags: vec!["iureocr".into()],
                ..Default::default()
            };
            api::upload_document(&sess, &local, &opts)
                .await
                .map_err(|e| format!("{file_name}: {e:#}"))?;
            names.push(file_name);
        }
        return Ok(IureUploadResult {
            target: request
                .case_title
                .unwrap_or_else(|| tr!("no project", "sin proyecto")),
            web_url: sess.account().web_url(),
            file_names: names,
        });
    }
    let dav = iure_webdav(&state)?;
    let folder = request.folder.clone().unwrap_or_default();
    for (index, f) in request.files.iter().enumerate() {
        let local = PathBuf::from(f);
        let file_name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let app2 = app.clone();
        let job_id = request.job_id.clone();
        let fname = file_name.clone();
        let last = Arc::new(Mutex::new(std::time::Instant::now()));
        let progress = move |sent: u64, total: u64| {
            let mut last = last.lock().unwrap();
            if last.elapsed().as_millis() > 120 || sent == total {
                *last = std::time::Instant::now();
                let _ = app2.emit(
                    "iure-upload-progress",
                    IureUploadProgress {
                        job_id: job_id.clone(),
                        file_name: fname.clone(),
                        index,
                        total_files,
                        sent,
                        total,
                    },
                );
            }
        };
        let up = dav
            .upload_with_fallback(&folder, &local, progress)
            .await
            .map_err(|e| format!("{e:#}"))?;
        names.push(up.file_name);
    }
    {
        let mut s = state.settings.lock().unwrap();
        s.iure_last_folder = Some(folder.clone());
        let _ = s.save(&state.settings_path);
    }
    Ok(IureUploadResult {
        target: if folder.is_empty() {
            tr!("the root folder", "la raíz")
        } else {
            folder
        },
        web_url: dav.acc.web_url(),
        file_names: names,
    })
}

#[tauri::command]
async fn iure_search_cases(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<api::CaseSummary>, String> {
    let sess = iure_session(&state).await?;
    api::cases(&sess, Some(&query), 50)
        .await
        .map_err(|e| format!("{e:#}"))
}

// ---------------------------------------------------------------------------
// Apps hermanas y OnlyOffice
// ---------------------------------------------------------------------------
#[tauri::command]
async fn apps_status(with_network: bool) -> Vec<iurefficient_connect::apps::AppStatus> {
    if with_network {
        iurefficient_connect::apps::status(&iure_user_agent()).await
    } else {
        iurefficient_connect::apps::installed()
    }
}

#[tauri::command]
fn launch_app(app: String) -> Result<(), String> {
    let id = iurefficient_connect::apps::AppId::parse(&app)
        .ok_or_else(|| tr!("unknown app: {app}", "app desconocida: {app}"))?;
    iurefficient_connect::apps::launch(id, &[]).map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OnlyOfficeStatus {
    installed: bool,
    path: Option<String>,
    download_url: &'static str,
}

/// OnlyOffice Desktop Editors, para editar el PDF o el documento: no lo incluimos,
/// sólo lo detectamos y, si falta, enlazamos su descarga.
fn onlyoffice_path() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        candidates.push("/usr/bin/onlyoffice-desktopeditors".into());
        candidates.push("/opt/onlyoffice/desktopeditors/DesktopEditors".into());
        candidates.push("/snap/bin/onlyoffice-desktopeditors".into());
        candidates.push("/var/lib/flatpak/exports/bin/org.onlyoffice.desktopeditors".into());
        if let Some(h) = dirs::home_dir() {
            candidates
                .push(h.join(".local/share/flatpak/exports/bin/org.onlyoffice.desktopeditors"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push("/Applications/ONLYOFFICE.app".into());
    }
    #[cfg(windows)]
    {
        candidates.push("C:\\Program Files\\ONLYOFFICE\\DesktopEditors\\DesktopEditors.exe".into());
        if let Some(l) = dirs::data_local_dir() {
            candidates.push(
                l.join("Programs")
                    .join("ONLYOFFICE")
                    .join("DesktopEditors")
                    .join("DesktopEditors.exe"),
            );
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

#[tauri::command]
fn onlyoffice_status() -> OnlyOfficeStatus {
    let path = onlyoffice_path();
    OnlyOfficeStatus {
        installed: path.is_some(),
        path: path.map(|p| p.to_string_lossy().into_owned()),
        download_url: lang::pick(
            "https://www.onlyoffice.com/download-desktop.aspx",
            "https://www.onlyoffice.com/es/download-desktop.aspx",
        ),
    }
}

#[tauri::command]
fn open_with_onlyoffice(path: String) -> Result<(), String> {
    let exe = onlyoffice_path().ok_or_else(|| {
        tr!(
            "OnlyOffice is not installed",
            "OnlyOffice no está instalado"
        )
    })?;
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-a")
            .arg(&exe)
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        tesseract::hidden_command(&exe)
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Actualizaciones (aviso con enlace cuando el actualizador no puede instalar)
// ---------------------------------------------------------------------------
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateNotice {
    version: String,
    url: String,
}

// ---------------------------------------------------------------------------
// Asistentes de IA: servidor MCP local (Claude Desktop, VS Code) y el de la
// instancia (Microsoft 365 Copilot)
// ---------------------------------------------------------------------------

/// Clave con la que IureOCR aparece en la configuración de los asistentes.
const MCP_KEY: &str = "iureocr";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentsStatus {
    claude_desktop: agents::Status,
    vscode: agents::Status,
}

#[tauri::command]
fn agents_status() -> AgentsStatus {
    AgentsStatus {
        claude_desktop: agents::claude_desktop_status(MCP_KEY),
        vscode: agents::vscode_status(MCP_KEY),
    }
}

#[tauri::command]
fn claude_desktop_connect() -> Result<agents::Status, String> {
    agents::claude_desktop_connect(MCP_KEY).map_err(|e| format!("{e:#}"))?;
    Ok(agents::claude_desktop_status(MCP_KEY))
}

#[tauri::command]
fn claude_desktop_disconnect() -> Result<agents::Status, String> {
    agents::claude_desktop_disconnect(MCP_KEY).map_err(|e| format!("{e:#}"))?;
    Ok(agents::claude_desktop_status(MCP_KEY))
}

/// Abre el enlace `vscode:mcp/install?…`; VS Code pide confirmación y lo guarda.
#[tauri::command]
fn vscode_connect() -> Result<(), String> {
    let url = agents::vscode_install_url(MCP_KEY).map_err(|e| format!("{e:#}"))?;
    log::info!("VS Code: abriendo el enlace de instalación MCP");
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| {
        tr!(
            "Could not open VS Code: {e}",
            "No se pudo abrir VS Code: {e}"
        )
    })
}

/// Los tokens de agente que creó esta función se reconocen por el nombre.
const COPILOT_TOKEN_NAME: &str = "Microsoft 365 Copilot";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CopilotStatus {
    signed_in: bool,
    endpoint_url: Option<String>,
    /// Página de la instancia donde se administran los tokens de agente.
    manage_url: Option<String>,
    tokens: Vec<api::McpTokenInfo>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CopilotToken {
    endpoint_url: String,
    token: String,
    info: api::McpTokenInfo,
}

fn manage_url(sess: &Session) -> Option<String> {
    sess.account()
        .api("/dashboard/settings/agents")
        .ok()
        .map(|u| u.to_string())
}

#[tauri::command]
async fn copilot_status(state: State<'_, AppState>) -> Result<CopilotStatus, String> {
    let off = |error: Option<String>| CopilotStatus {
        signed_in: false,
        endpoint_url: None,
        manage_url: None,
        tokens: vec![],
        error,
    };
    let sess = match iure_session(&state).await {
        Ok(s) => s,
        Err(_) => return Ok(off(None)),
    };
    match api::list_mcp_tokens(&sess).await {
        Ok(t) => Ok(CopilotStatus {
            signed_in: true,
            endpoint_url: Some(t.endpoint_url),
            manage_url: manage_url(&sess),
            tokens: t
                .tokens
                .into_iter()
                .filter(|t| t.is_valid && t.name.starts_with(COPILOT_TOKEN_NAME))
                .collect(),
            error: None,
        }),
        Err(e) => Ok(CopilotStatus {
            signed_in: true,
            manage_url: manage_url(&sess),
            ..off(Some(format!("{e:#}")))
        }),
    }
}

/// Crea un token de agente para Microsoft 365 Copilot (un año de vigencia). El secreto
/// sólo se muestra ahora: no se guarda en el equipo, porque lo usa Copilot, no la app.
#[tauri::command]
async fn copilot_create_token(state: State<'_, AppState>) -> Result<CopilotToken, String> {
    let sess = iure_session(&state).await?;
    let list = api::list_mcp_tokens(&sess)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let name = tr!(
        "{COPILOT_TOKEN_NAME} (created from {APP_NAME})",
        "{COPILOT_TOKEN_NAME} (creado desde {APP_NAME})"
    );
    let created = api::create_mcp_token(&sess, &name, Some(365))
        .await
        .map_err(|e| format!("{e:#}"))?;
    log::info!("token de agente para Microsoft 365 Copilot creado");
    Ok(CopilotToken {
        endpoint_url: list.endpoint_url,
        token: created.secret,
        info: created.info,
    })
}

#[tauri::command]
async fn copilot_revoke_token(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let sess = iure_session(&state).await?;
    api::revoke_mcp_token(&sess, &id)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn check_update_notice() -> Result<Option<UpdateNotice>, String> {
    // Desde la Store, las versiones nuevas llegan por la Store (su política no permite
    // avisar ni descargar actualizaciones por otra vía).
    if store::from_store() {
        return Ok(None);
    }
    let r = iurefficient_connect::releases::consultar(
        "ellaguno/iureocr",
        env!("CARGO_PKG_VERSION"),
        &iure_user_agent(),
    )
    .await
    .map_err(|e| format!("{e:#}"))?;
    Ok(r.map(|r| UpdateNotice {
        version: r.version,
        url: r.url,
    }))
}

// ---------------------------------------------------------------------------
// Arranque
// ---------------------------------------------------------------------------

/// La misma carpeta de recursos que usa Tauri, calculada sin arrancar Tauri.
fn standalone_resource_dir() -> Option<PathBuf> {
    let info = tauri::PackageInfo {
        name: APP_NAME.into(),
        version: env!("CARGO_PKG_VERSION").parse().ok()?,
        authors: env!("CARGO_PKG_AUTHORS"),
        description: env!("CARGO_PKG_DESCRIPTION"),
        crate_name: env!("CARGO_PKG_NAME"),
    };
    tauri::utils::platform::resource_dir(&info, &tauri::Env::default()).ok()
}

/// `IureOCR --mcp`: servidor MCP por stdio, sin ventana. Devuelve el código de salida.
pub fn run_mcp() -> i32 {
    init_logging("iureocr-mcp");
    let settings_path = dirs::config_dir()
        .map(|d| d.join("com.iurefficient.iureocr").join("settings.json"))
        .unwrap_or_default();
    let settings = Settings::load(&settings_path);
    lang::set(lang::resolve(&settings.ui_language));
    let resource_dir = standalone_resource_dir();
    log::info!("modo MCP; recursos en {:?}", resource_dir);
    mcp::serve(settings, resource_dir)
}

/// Configuración para registrar este ejecutable como servidor MCP en un cliente
/// (Claude Desktop, Claude Code, VS Code): `{"command": …, "args": ["--mcp"]}`.
pub fn mcp_client_config() -> serde_json::Value {
    let entry = agents::server_entry()
        .unwrap_or_else(|_| serde_json::json!({"command": APP_NAME, "args": ["--mcp"]}));
    serde_json::json!({ "mcpServers": { MCP_KEY: entry } })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging("iureocr");
    let from_store = store::from_store();
    if from_store {
        log::info!("paquete de Microsoft Store: sin actualizador propio");
    }
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
            let args: Vec<String> = argv
                .into_iter()
                .skip(1)
                .filter(|a| !a.starts_with('-') && !a.contains("://"))
                .collect();
            if !args.is_empty() {
                let _ = app.emit("launch-args", args);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_process::init());
    // La versión de la Store la actualiza la Store: sin el plugin, la app no puede
    // descargar ni instalar versiones por su cuenta.
    if !from_store {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }
    builder
        .setup(move |app| {
            // Empaquetada, el esquema lo declara el manifiesto MSIX (y el registro que
            // escribiría aquí quedaría virtualizado dentro del paquete).
            #[cfg(any(windows, target_os = "linux"))]
            if !from_store {
                use tauri_plugin_deep_link::DeepLinkExt;
                if let Err(e) = app.deep_link().register_all() {
                    log::warn!("no se pudo registrar el esquema iureocr://: {e}");
                }
            }
            let config_dir = app.path().app_config_dir()?;
            let settings_path = config_dir.join("settings.json");
            let mut settings = Settings::load(&settings_path);
            lang::set(lang::resolve(&settings.ui_language));
            // Sin cuenta configurada: la que dejó otra app de Iurefficient en este equipo.
            if settings.iure_domain.trim().is_empty() || settings.iure_email.trim().is_empty() {
                if let Some(a) = iurefficient_connect::account::active() {
                    log::info!(
                        "cuenta de Iurefficient tomada de la cuenta activa compartida (la dejó {})",
                        a.app
                    );
                    settings.iure_domain = a.domain;
                    settings.iure_email = a.email;
                    let _ = settings.save(&settings_path);
                }
            }
            let resource_dir = app.path().resource_dir().ok();
            match tesseract::locate(resource_dir.as_deref()) {
                Ok(t) => log::info!(
                    "Tesseract {} en {} (idiomas: {}){}",
                    t.version,
                    t.exe,
                    t.languages.join(", "),
                    if t.bundled { ", empaquetado" } else { "" }
                ),
                Err(e) => log::warn!("{e}"),
            }
            app.manage(AppState {
                settings_path,
                settings: Arc::new(Mutex::new(settings)),
                resource_dir,
                jobs: Mutex::new(HashMap::new()),
                ocr: ocr::Worker::new(),
                iure_session: tokio::sync::Mutex::new(None),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            set_settings,
            ui_language,
            system_info,
            reveal_path,
            read_text_file,
            file_size,
            launch_args,
            ocr_start,
            ocr_cancel,
            pdf_page_count,
            pdf_page_sizes,
            pdf_thumbnails,
            pdf_edit_pages,
            pdf_redact,
            pdf_bates,
            pdf_session_start,
            pdf_session_save,
            pdf_session_discard,
            iure_login,
            iure_session_status,
            iure_logout,
            iure_ensure_webdav_password,
            iure_test_connection,
            iure_list,
            iure_upload,
            iure_search_cases,
            apps_status,
            launch_app,
            onlyoffice_status,
            open_with_onlyoffice,
            agents_status,
            claude_desktop_connect,
            claude_desktop_disconnect,
            vscode_connect,
            copilot_status,
            copilot_create_token,
            copilot_revoke_token,
            check_update_notice,
        ])
        .run(tauri::generate_context!())
        .expect("error al iniciar IureOCR");
}
