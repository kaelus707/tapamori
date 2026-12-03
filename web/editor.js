// Tapamori editor. The full editor comes in v0.4 Task 6.
"use strict";

// The tray opens /edit#<secret>. Keep the secret in memory only and drop it from the address bar at once.
const editorSecret = /^#[0-9a-f]{64}$/.test(location.hash) ? location.hash.slice(1) : "";
history.replaceState(null, "", "/edit");

if (!editorSecret) {
  const hint = document.createElement("p");
  hint.textContent = "Open the editor from the Tapamori tray menu (Edit buttons).";
  document.getElementById("editor").append(hint);
}
