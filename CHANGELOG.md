# Registro de cambios

El formato sigue [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/) y las
versiones, [SemVer](https://semver.org/lang/es/).

## [Sin publicar]

## [0.6.3] — 2026-12-30

### Añadido

- **`ocr_text` (MCP): leer un escaneo sin crear archivos.** Devuelve sólo el texto,
  por rango de páginas, y sigue donde se quedó como `extract_text`. En un PDF mixto
  reconoce nada más las páginas sin capa de texto; `ocrPages` dice cuántas. Sirve a
  buscadores como IureFiles, que no pueden escribir junto a los originales.

### Cambiado

- La carpeta temporal del OCR, que guarda imágenes de las páginas, sólo la puede leer
  el usuario en Linux y macOS.
- Si el cliente MCP se cierra a medio OCR, se detiene a Tesseract y se borra esa carpeta; al
  arrancar, también las que hayan quedado de más de un día.
- Tesseract usa un hilo por página en vez de cuatro. No es más lento, y con el equipo ocupado
  una página ya no tarda minutos.

### Corregido

- **`extract_text` lento en documentos largos.** Cada llamada extraía todas las
  páginas hasta el final y descartaba las que no cabían; ahora se detiene al llenar
  la respuesta.
- **Guiones de fin de línea.** El texto traía el carácter de control U+0002 en lugar
  del guion («transfor␂mación»). Ahora une la palabra partida y conserva el guion de
  los compuestos («casas-habitación»), según cómo aparezcan en el propio documento.

## [0.6.2] — 2026-11-26

### Añadido

- **Paquete MSIX para Microsoft Store.** El job de Windows genera
  `iureocr-windows-x64.msix` (artefactos `msix-store` y `msix-prueba`) con
  Tesseract y los modelos de español e inglés dentro, y lo prueba instalándolo y
  haciendo OCR por MCP. Política de privacidad en `PRIVACY.md`.

### Cambiado

- Instalada desde Microsoft Store, la app no carga el actualizador ni avisa de
  versiones nuevas (la actualiza la Store); en Ajustes se indica así. Registra
  el alias `iureocr.exe` en Claude Desktop y VS Code en lugar de la ruta del
  paquete.
- `iurefficient-connect` 0.9.1 (antes 0.7.1), la misma que usa IureDesk.

### Corregido

- **Páginas de un PDF que ya tenía texto.** Al omitir el OCR, `ocr_file` (MCP)
  respondía `pages: 0`; ahora informa el número real de páginas.

## [0.6.1] — 2026-10-21

### Corregido

- **Selección de texto en modo oscuro.** El texto seleccionado casi no se veía:
  el fondo de la selección era del tono del panel y el texto no tenía color
  propio. Ahora la selección es azul con texto blanco en oscuro y azul claro con
  texto oscuro en claro.

## [0.6.0] — 2026-10-12

### Añadido

- **Testado.** En la ventana de páginas, «Testar…» abre la página (la primera
  seleccionada) para marcar zonas; al confirmar se elimina para siempre lo que hay
  debajo: el texto, también la capa invisible del OCR, y los píxeles de la imagen
  escaneada (también en escaneos JPEG). El resultado se verifica y, si queda algo bajo
  una marca, no se escribe nada.
- **Numeración Bates** de todas las páginas: prefijo, sufijo, cifras, número inicial,
  posición (encabezado o pie, izquierda, centro o derecha) y tamaño, con vista previa.
- Testado y Bates usan el motor de [PdfCraft](https://github.com/storytold/pdfcraft)
  (MIT OR Apache-2.0); la atribución está en `NOTICE`.
- Rotar páginas tiene un menú con 90° a la derecha, 180° y 90° a la izquierda; el botón
  sigue girando 90° a la derecha.

Previsto: unir PDF, dividir por rangos, proteger con contraseña,
marca de agua; compresión real de imágenes (v2); rescate de páginas
ilegibles con un modelo de visión, primero por el motor de la instancia u OpenRouter
y después en local; lista de documentos pendientes de OCR de la instancia; Tesseract
incluido también en macOS.

### Cambiado

- **La ventana de páginas trabaja en una sesión.** Ya no escribe un PDF nuevo por cada
  edición (« - rotado - reordenado - …»): las ediciones se acumulan en una copia temporal
  y la ventana sigue abierta; al terminar se elige «Guardar como copia»
  (« - editado.pdf») o «Reemplazar original» (con confirmación). Cerrar con cambios
  pregunta antes de descartarlos. Tras cada edición sólo se vuelven a dibujar las
  páginas que cambiaron. La herramienta `edit_pdf_pages` del servidor MCP no cambia.
- Conector `iurefficient-connect` 0.7.1: la tarjeta de apps de Iurefficient muestra
  el editor como «iureditor».

## [0.5.1] — 2026-09-29

### Corregido

- **Actualizar desde la app en Linux con el paquete .deb o .rpm.** El actualizador
  bajaba el AppImage, lo rechazaba («update is not a valid deb package») y el aviso
  «Descargando…» desaparecía sin hacer nada. Ahora cada release publica el .deb y el
  .rpm firmados y la app instala el mismo tipo de paquete que tiene (pide la contraseña
  de administrador). Quien tenga la 0.5.0 o anterior por .deb debe instalar esta
  versión a mano una vez.
- Si la instalación de una actualización falla, se muestra el error con un botón para
  abrir la página de descarga, en vez de no pasar nada.

## [0.5.0] — 2026-09-28

### Añadido

- **Servidor MCP local (`IureOCR --mcp`).** Claude Desktop, Claude Code o Copilot en
  VS Code pueden hacer OCR, leer el texto de un PDF por páginas, ver una página como
  imagen y editar páginas en este equipo, sin ventana y sin llave de OpenRouter: el
  modelo del cliente hace el resto. `IureOCR --mcp-config` imprime la configuración
  que hay que pegar. Ver «Uso desde Claude, Copilot y otros agentes» en el README.
- **Ajustes → Asistentes de IA.** Detecta qué asistentes hay y conecta cada uno:
  Microsoft 365 Copilot con un token de agente de la instancia (URL, token y pasos para
  Copilot Studio; se revoca desde ahí), GitHub Copilot en VS Code con su enlace de
  instalación y Claude Desktop escribiendo su configuración.

## [0.4.0] — 2026-09-25

### Añadido

- **Interfaz en inglés y español.** Arranca en inglés, o en español si el
  sistema operativo está en español; se puede elegir en Ajustes → Apariencia
  (Automático, English, Español) y cambia al momento. El idioma del OCR es
  independiente y no cambia.
- El instalador de Windows sigue el idioma del sistema.

### Cambiado

- Los sufijos de los PDF editados siguen el idioma de la interfaz
  (« - rotated» / « - rotado», « - pages removed» / « - sin páginas», …).
- README en inglés; la versión en español queda en `README.es.md`.
- Conector iurefficient-connect 0.6.0: los mensajes de la cuenta de
  Iurefficient también salen en el idioma elegido.

## [0.3.3] — 2026-09-25

### Añadido

- La barra lateral se puede colapsar (sólo iconos) y se colapsa sola con la
  ventana de 1000 px o menos; en ventanas anchas se recuerda la preferencia.

## [0.3.0] — 2026-09-22

### Añadido

- **Visor interno** («Ver», o clic en cualquier miniatura): páginas en scroll
  continuo, ir a página, zoom (botones, `+`/`-`, Ctrl+rueda) y teclado (RePág, AvPág,
  Inicio, Fin, Esc). Sólo se dibujan las páginas visibles, a la resolución que ocupan
  en pantalla, así que abre expedientes de cientos de páginas sin esperar. Resalta la
  página que se está reconociendo y, al terminar el OCR, muestra el PDF resultante.
- **Reordenar páginas** en la cuadrícula: arrastrando miniaturas (si la página
  arrastrada está seleccionada, se mueven todas las seleccionadas), con «Al principio»,
  «Al final» y «Orden inverso». «Guardar orden» escribe ` - reordenado.pdf` junto al
  original; las páginas conservan los atributos que heredaban del árbol de páginas.
- Doble clic en una página de la cuadrícula la abre en el visor.
- Ajuste **«Reconocer el texto en cuanto se abre un archivo»** (apagado por
  defecto) y botón «Reconocer texto de N» para lanzar el OCR de todos los abiertos.

### Cambiado

- Abrir un archivo **ya no lanza el OCR**: queda en la lista «Sin OCR» para verlo,
  editar sus páginas o subirlo, y el OCR se pide con «Reconocer texto». Quien prefiera
  el comportamiento anterior lo activa en Ajustes.
- «Abrir PDF» pasa a «Abrir fuera» (la aplicación del sistema); «Ver» usa el visor.
- La sección se llama «Documentos».

### Corregido

- «Páginas» se quedaba en «Contando páginas…»: el recuento se escribía en una copia
  no reactiva del archivo y la interfaz nunca se enteraba. Si el archivo no se puede
  leer, ahora se avisa en lugar de esperar para siempre.

## [0.2.0] — 2026-09-22

### Añadido

- **Miniaturas de las páginas** en cada archivo, con la página que se está
  reconociendo resaltada, y una vista de páginas en cuadrícula («Páginas»).
- **Edición gráfica de páginas**: en la cuadrícula se marcan páginas y se pueden
  **quitar**, **conservar sólo esas** o **rotar** 90°. Cada edición escribe un PDF
  nuevo junto al original (` - sin páginas`, ` - páginas`, ` - rotado`), que aparece
  en la lista listo para abrir, guardar en Iurefficient o pasar por OCR.
- Miniatura también para imágenes sueltas.

### Corregido

- «Abrir PDF» fallaba con `plugin opener open_path not allowed`: faltaba el permiso
  para abrir rutas de archivo.

### Cambiado

- pdfium se comparte entre el OCR y las miniaturas (una sola inicialización por proceso).

## [0.1.0] — 2026-09-22

Primera versión: el prototipo de OCR para validar calidad y empaquetado.

### Añadido

- OCR local de PDF escaneados e imágenes con Tesseract (español e inglés), con PDF
  de salida buscable y `.txt`. pdfium rasteriza las páginas; Tesseract genera el PDF.
- Cola con progreso por página, cancelación, reintento y «forzar OCR» para PDF que
  ya tienen texto (se omiten por defecto, con el mismo umbral que el servidor).
- Guardar el resultado en Iurefficient: en un proyecto o en una carpeta del árbol
  de documentos. Cuenta, llavero y sesión compartidos con IureDav, IureTranscribe e
  IureEditor (conector 0.5.0).
- Detección de OnlyOffice para editar el resultado, con enlace de descarga si falta.
- Windows: Tesseract incluido en el instalador. Linux: dependencia del paquete del
  sistema. macOS: `brew install tesseract` por ahora.
- Actualizador firmado, aviso de versiones nuevas, registro en archivo, enlaces
  `iureocr://` y apertura de archivos desde el sistema.
