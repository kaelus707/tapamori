# Tapamori v0.1 – Design

Stand: 2026-12-03 · Status: zur Freigabe

## Wozu

Ein iPad neben dem Schreibtisch wird zum Touch-Bedienfeld für den Windows-PC, als freie Alternative zum Elgato Stream Deck. Andere sollen es ohne Entwicklungsumgebung herunterladen und ausprobieren können: EXE starten, Adresse in Safari öffnen, Code eingeben, fertig.

## Ziele (v0.1)

- Web-Oberfläche für iPad und Safari mit großen, frei belegbaren Tasten. Der Stil ist minimalistisch und leicht futuristisch.
- Eine portable Windows-EXE liefert die Oberfläche aus und führt die Aktionen in der angemeldeten Windows-Sitzung aus.
- Das iPad wird per Kopplungscode verbunden.
- Aktionen:
  - Programm, Datei oder URL starten
  - Tastenkürzel senden
  - Lautstärke lauter, leiser und stumm
  - Medien abspielen/pausieren, nächster und vorheriger Titel
  - Windows sperren
- Ein sofort nutzbares Beispiel-Deck ist dabei. Eigene Tasten trägt man in eine dokumentierte Konfigurationsdatei ein.
- Tapamori braucht kein Cloud-Konto und läuft nur im Heimnetz.
- Ein GitHub Release liefert die portable EXE. Die README ist kurz und englisch und erklärt Installation, Kopplung und eigene Tasten.

## Nicht-Ziele (später oder nie)

- **Später:** visueller Button-Editor, mehrere Seiten und Profile, Integrationen wie OBS oder AdGuard Home
- **Nie:** Docker-Variante, Host für macOS oder Linux, HTTPS, Installer und Autostart

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es technisch läuft)

- Der Client kann dem Host beliebige Befehle schicken. **Der Client sendet nur eine Tasten-ID.** Was dahinter passiert, steht ausschließlich in der lokalen Konfiguration auf dem PC.
- Tapamori braucht Adminrechte, eine Installation oder ein Konto.
- Ein Gerät ohne Kopplung kann Aktionen auslösen.

## Rahmenbedingungen

- **Host:** Windows 10/11 x64. **Client:** Safari auf iPadOS, Querformat ist der Hauptfall.
- Im Heimnetz läuft einfaches HTTP. Die README sagt offen, dass die Verbindung nicht verschlüsselt ist.
- **Lizenz:** PolyForm Strict 1.0.0 mit Zusatzerlaubnis für kommerzielle Nutzung (`LICENSE.md`). Das Projekt ist source-available und nicht Open Source. Fremde Pull Requests werden nicht angenommen, Issues schon.
- Die EXE ist unsigniert. Die README erklärt die SmartScreen-Warnung („Weitere Informationen → Trotzdem ausführen“) und die Firewall-Abfrage (privates Netzwerk erlauben).
- Tastenkürzel erreichen keine Fenster, die als Administrator laufen, solange Tapamori nicht selbst als Administrator läuft. Diese Grenze kommt in die README.

## Ansätze

| Ansatz | Bewertung |
|---|---|
| **Rust, einzelne EXE** mit eingebettetem Web-UI und Windows-API über das `windows`-Crate | **Gewählt.** Ergibt eine kleine portable EXE (etwa 5 MB) ohne Laufzeitumgebung, und Rust hat der Auftraggeber ausdrücklich gewünscht. |
| Rust mit Tauri (Desktop-Fenster) | Verworfen. Der PC braucht keine eigene Oberfläche, Tauri wäre nur Ballast. |
| Python mit PyInstaller | Verworfen. Die EXE wäre 3- bis 5-mal so groß, Virenscanner melden solche EXEs häufig fälschlich, und der Python-Prototyp (`Project-Velora.zip`) liegt nicht vor. |

## Aufbau

```
tapamori.exe  (Rust: axum + tokio)
├── GET  /             → eingebettetes Web-UI (HTML/CSS/JS, kein Build-Schritt)
├── POST /api/pair     {code}  → {token}
├── GET  /api/deck     (Token) → Tasten: id, label, icon, color + Rasterspalten
└── POST /api/press    {id} (Token) → führt die konfigurierte Aktion aus → ok/Fehlertext
```

- **Kein WebSocket.** Ein einfacher `fetch`-POST pro Tastendruck reicht im LAN.
- **Tasten-ID** ist die Position im Deck (Index). Das Deck wird bei jedem `GET /api/deck` neu aus der Datei gelesen. Nach Änderungen an der TOML lädt man die Seite im iPad neu, ein Neustart ist nicht nötig.
- **Konfiguration:** `tapamori.toml` liegt neben der EXE. Fehlt sie, schreibt die EXE beim Start das eingebettete Beispiel-Deck dorthin. Ist die Datei fehlerhaft, gibt die Konsole eine klare Meldung mit Zeilennummer aus, und die EXE beendet sich nicht kommentarlos.
- **Konsole:** Beim Start zeigt ein Konsolenfenster:
  - alle LAN-Adressen als `http://<ip>:<port>`
  - den Kopplungscode
  - jeden Tastendruck und jeden Fehler

  Einen Tray-Icon gibt es in v0.1 nicht.

### Kopplung und Sicherheit

- Bei jedem Start erzeugt die EXE einen zufälligen 6-stelligen Code und zeigt ihn in der Konsole an. Der Code gilt, solange das Programm läuft.
- `POST /api/pair` mit richtigem Code liefert ein zufälliges Token (32 Byte, hex). Der Host speichert es in `tapamori-devices.json` neben der EXE, das iPad in `localStorage`.
- **Schutz gegen Durchprobieren:** Nach 5 falschen Codes ist die Kopplung 60 s gesperrt (global, nicht pro IP).
- `/api/deck` und `/api/press` verlangen den Header `Authorization: Bearer <token>`. Ohne gültiges Token antworten sie mit 401, und das UI zeigt wieder die Code-Eingabe.
- **Gerät entfernen:** `tapamori-devices.json` löschen (README).
- Der Server lauscht auf `0.0.0.0:<port>`. Der Standard-Port ist 7878 und lässt sich in der TOML ändern.

### Aktionen (Windows)

| `action` | Felder | Umsetzung |
|---|---|---|
| `launch` | `target`, optional `args` | `ShellExecuteW("open")`: deckt .exe, .lnk, Ordner, URLs und `steam://`-Links ab |
| `hotkey` | `keys` z. B. `"ctrl+shift+esc"`, `"win+d"` | `SendInput`: Modifier drücken, Taste drücken, alles in umgekehrter Reihenfolge loslassen |
| `volume_up` / `volume_down` / `mute` | – | `SendInput` mit `VK_VOLUME_*`; Windows zeigt dabei seine eigene Lautstärkeanzeige |
| `play_pause` / `next` / `previous` | – | `SendInput` mit `VK_MEDIA_*` |
| `lock` | – | `LockWorkStation()` |

Unbekannte Aktionen oder Tastennamen lehnt die EXE schon beim Laden der Konfiguration ab, nicht erst beim Drücken.

### Konfigurationsformat (Entwurf)

```toml
port = 7878
columns = 5

[[button]]
label = "Browser"
icon = "🌐"          # Emoji oder kurzer Text
color = "#38bdf8"    # optionaler Akzent
action = "launch"
target = "https://github.com"

[[button]]
label = "Task Manager"
icon = "📊"
action = "hotkey"
keys = "ctrl+shift+esc"

[[button]]
label = "Lock"
icon = "🔒"
action = "lock"
```

**Beispiel-Deck (15 Tasten, 5×3)** mit Aktionen, die auf jedem Windows-PC funktionieren:

- **Starten:** Explorer, Rechner, Editor, Browser-URL
- **Kürzel:** Task-Manager, Desktop anzeigen (`win+d`), Bildschirmausschnitt (`win+shift+s`)
- **Lautstärke:** leiser, lauter, stumm
- **Medien:** vorheriger Titel, abspielen/pausieren, nächster Titel
- **System:** sperren

### Web-UI

- **Aussehen:** dunkler, fast schwarzer Hintergrund. Die Tasten sind abgerundet und haben eine dünne Akzentkante. Beim Drücken leuchten sie kurz auf. Danach zeigt die Taste kurz grün (ok) oder rot (Fehler).
- **Raster:** Die Spaltenzahl kommt aus der Konfiguration. Die Tasten füllen den Bildschirm, ohne zu scrollen, wenn sie in den Bildschirm passen.
- **Touch:** `touch-action: manipulation`, keine Textauswahl, kein Doppeltipp-Zoom.
- **Zum Home-Bildschirm:** Meta-Tags für Vollbild (`apple-mobile-web-app-capable`) und ein Icon.
- **Grenzen von HTTP:** Die Wake-Lock-API funktioniert ohne HTTPS nicht. Die README empfiehlt deshalb, am iPad die Auto-Sperre abzuschalten.

## Prüfung

- **Automatisch (`cargo test`):**
  - Konfiguration parsen, mit gültigen und fehlerhaften Fällen
  - Tasten-String parsen
  - Kopplung: richtiger Code, falscher Code, Sperre nach 5 Fehlversuchen
  - 401 ohne Token
- **Manuell, Ende zu Ende:** EXE auf echtem Windows starten, mit iPad-Safari koppeln und jede Aktion des Beispiel-Decks auslösen. **Der Abschlussbericht nennt ausdrücklich, was auf echtem Windows und echtem iPad getestet wurde und was nicht.**

## Veröffentlichung

- **GitHub Actions bei Tag `v*`:** baut `x86_64-pc-windows-msvc` im Release-Modus und hängt `tapamori.exe` an ein GitHub Release.
- **README (englisch):**
  - Was es ist
  - Download
  - Erster Start (SmartScreen, Firewall)
  - Koppeln
  - Eigene Tasten mit allen Aktionen und Tastennamen
  - Grenzen (HTTP, Admin-Fenster)
  - Lizenzhinweis

## Dem Builder überlassen

- Genaue Crate-Wahl über `axum`, `tokio`, `serde`, `toml` und `windows` hinaus, zum Beispiel wie die Web-Dateien eingebettet werden (`include_str!` reicht vermutlich)
- Genaue Gestaltung im Rahmen von „minimalistisch und leicht futuristisch“
- Liste der unterstützten Tastennamen (mindestens a–z, 0–9, F1–F24, Pfeile, Enter, Esc, Tab, Space, Modifier)
- App-Icon

## Entscheidungen von Claude (bitte prüfen)

- Einfaches HTTP-POST statt WebSocket
- Kopplungscode neu bei jedem Start, Sperre nach 5 Fehlversuchen
- Lautstärke über Medientasten statt über die Windows-Audio-API (die Lautstärke ändert sich in Windows-Schritten, kein Prozentwert einstellbar)
- Konsolenfenster statt Tray-Icon in v0.1
- Kein HTTPS, Risiko in der README benannt
