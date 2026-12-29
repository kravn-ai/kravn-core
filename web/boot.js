// Carga el panel (Rust compilado a WebAssembly) y lo conecta con el editor.
import init, { receive, receive_image, start } from './panel/kravn_panel.js'

const vscode = acquireVsCodeApi()
globalThis.kravnPost = (json) => vscode.postMessage(json)
// Lo elegido en esta ventana; una ventana nueva empieza con lo último que se eligió en el proyecto.
const given = JSON.parse(document.body.dataset.preferences)
const { settings, ...recent } = given
const preferences = { ...recent, ...vscode.getState() }
globalThis.kravnLoad = (key) => settings[key] ?? preferences[key]
globalThis.kravnSave = (key, value) => {
  preferences[key] = value
  vscode.setState(preferences)
  vscode.postMessage(JSON.stringify({ type: 'save', key, value }))
}

const takeImages = (e, transfer) => {
  const images = [...(transfer?.files ?? [])].filter((f) => f.type.startsWith('image/'))
  if (images.length) e.preventDefault()
  for (const file of images) {
    const reader = new FileReader()
    reader.onload = () => receive_image(file.name || 'imagen', file.type, reader.result.split(',')[1])
    reader.readAsDataURL(file)
  }
}
window.addEventListener('paste', (e) => takeImages(e, e.clipboardData))
window.addEventListener('dragover', (e) => e.preventDefault())
window.addEventListener('drop', (e) => takeImages(e, e.dataTransfer))
init({ module_or_path: new URL('./panel/kravn_panel_bg.wasm', import.meta.url) })
  .then(() => {
    // Antes de cargar no hay quién reciba; al iniciar, el panel pide todo lo que necesita.
    window.addEventListener('message', (e) => typeof e.data === 'string' && receive(e.data))
    start()
  })
  .catch((e) => { document.body.textContent = `No se pudo cargar Kravn Code: ${e}` })
