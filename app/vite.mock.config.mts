// The interface in an ordinary browser with a fake window.api (scripts/mock-api.js), to check interface changes
// without the desktop app. Open http://localhost:5177/#/chat (panel) or #/main (toolbar).
import { defineConfig, mergeConfig } from "vite"
import tauri from "./vite.tauri.config.mts"

export default mergeConfig(
  tauri,
  defineConfig({
    server: { port: 5177 },
    plugins: [
      {
        name: "mock-api",
        apply: "serve",
        // Module scripts run in document order, so window.api exists before the app's own script.
        transformIndexHtml: () => [
          { tag: "script", attrs: { type: "module", src: "/scripts/mock-api.js" }, injectTo: "head-prepend" },
          // An empty icon, so the browser does not report a missing favicon.ico as a console error.
          { tag: "link", attrs: { rel: "icon", href: "data:," }, injectTo: "head" }
        ]
      }
    ]
  })
)
