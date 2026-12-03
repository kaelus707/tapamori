# Tapamori v0.1 – Design

Stand: 2026-12-03 · Status: zur Freigabe (Grilling-Runde abgeschlossen)

## Wozu

Ein iPad neben dem Schreibtisch wird zum Touch-Bedienfeld für den Windows-PC, als freie Alternative zum Elgato Stream Deck. Andere sollen es ohne Entwicklungsumgebung herunterladen und ausprobieren können: EXE starten, QR-Code scannen, Code eingeben, fertig.

## Ziele (v0.1)

- Web-Oberfläche für iPad und Safari mit großen, frei belegbaren Tasten.
  - Der Stil ist minimalistisch und leicht futuristisch.
  - Optimiert ist sie für das iPad im Querformat. Das Raster passt sich aber an jedes Gerät an, zum Beispiel ein Handy.
  - Die Oberflächensprache ist Englisch.
- Eine portable Windows-EXE liefert die Oberfläche aus und führt die Aktionen in der angemeldeten Windows-Sitzung aus.
- Gekoppelt wird per festem Kopplungscode, den man manuell neu erzeugen kann. Beliebig viele Geräte lassen sich koppeln.
- Aktionen:
  - Programm, Datei oder URL starten
  - Tastenkürzel senden
  - Lautstärke lauter, leiser und stumm (lauter und leiser wiederholen sich, solange man die Taste hält)
  - Medien abspielen/pausieren, nächster und vorheriger Titel
  - Windows sperren
- Ein sofort nutzbares Beispiel-Deck ist dabei. Eigene Tasten trägt man in eine dokumentierte Konfigurationsdatei ein.
- Tapamori braucht kein Cloud-Konto und läuft nur im Heimnetz.
- Ein GitHub Release liefert die portable EXE. Die README ist kurz und englisch und erklärt:
  - Installation
  - Autostart über `shell:startup`
  - Kopplung
  - eigene Tasten

## Roadmap (bewusst nicht in v0.1)

**v0.2**
- **Symbol im Infobereich** unten rechts mit diesen Menüpunkten:
  - „Adresse/QR anzeigen“
  - „Neuer Kopplungscode“
  - Häkchen „Mit Windows starten“
  - „Beenden“

  Es ersetzt das Konsolenfenster.
- **Live-Zustand der Tasten** über WebSocket: Stumm an/aus, ob gerade etwas spielt, aktuelle Lautstärke.
- **Lautstärke-Schieberegler** mit direktem Wert über die Windows-Audio-API (`IAudioEndpointVolume`). Er zeigt dank Live-Zustand immer den richtigen Stand.

**Später**
- Visueller Button-Editor, eigene Bilder als Tastensymbol
- Mehrere Seiten und Profile
- Integrationen wie OBS oder AdGuard Home

**Nie:** Docker-Variante, Host für macOS oder Linux, HTTPS

## Anti-Ziele (wäre ein Fehlschlag, auch wenn es technisch läuft)

- Der Client kann dem Host beliebige Befehle schicken. **Der Client sendet nur eine Tasten-ID.** Was dahinter passiert, steht ausschließlich in der lokalen Konfiguration auf dem PC.
- Tapamori braucht Adminrechte, eine Installation oder ein Konto.
- Ein Gerät ohne Kopplung kann Aktionen auslösen.

## Rahmenbedingungen

- **Host:** Windows 10/11 x64. **Client:** Getestet und zugesagt wird nur Safari auf iPadOS.
- Im Heimnetz läuft einfaches HTTP. Die README sagt offen, dass die Verbindung nicht verschlüsselt ist.
- **Lizenz:** PolyForm Strict 1.0.0 mit Zusatzerlaubnis für kommerzielle Nutzung (`LICENSE.md`). Das Projekt ist source-available und nicht Open Source. Fremde Pull Requests werden nicht angenommen, Issues schon.
- Die EXE ist unsigniert. Die README erklärt die SmartScreen-Warnung („Weitere Informationen → Trotzdem ausführen“) und die Firewall-Abfrage (privates Netzwerk erlauben).
- Tastenkürzel erreichen keine Fenster, die als Administrator laufen, solange Tapamori nicht selbst als Administrator läuft. Diese Grenze kommt in die README.
- Der Ordner mit der EXE muss beschreibbar sein, zum Beispiel nicht `Program Files`. Auch das kommt in die README.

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
├── GET  /api/deck     (Token) → Tasten (id, label, icon, color, repeat), Spalten, optional Konfigurationsfehler
└── POST /api/press    {id} (Token) → führt die konfigurierte Aktion aus → ok/Fehlertext
```

- **Kein WebSocket in v0.1.** Ein einfacher `fetch`-POST pro Tastendruck reicht. WebSocket kommt mit dem Live-Zustand in v0.2.
- **Tasten-ID** ist die Position im Deck (Index).
- **Konfiguration:** `tapamori.toml` liegt neben der EXE. Fehlt sie, schreibt die EXE beim Start das eingebettete Beispiel-Deck dorthin.
- **Neu laden:** Bei jedem `GET /api/deck` liest die EXE die TOML neu. Nach Änderungen lädt man die Seite im iPad neu, ein Neustart ist nicht nötig.
- **Fehlerhafte TOML:**
  - Das zuletzt gültige Deck bleibt aktiv.
  - Die Antwort enthält zusätzlich den Fehler mit Zeilennummer. Das iPad zeigt ihn als Hinweisbalken, die Konsole gibt ihn ebenfalls aus.
  - Ist die Datei schon beim ersten Start kaputt, startet der Server trotzdem. Das Deck ist dann leer, und der Hinweisbalken nennt den Fehler.
- **Zustand:** `tapamori-state.json` liegt neben der EXE und enthält den Kopplungscode und die Geräte-Schlüssel. Absichtlich steht nichts davon in der TOML, damit man die TOML teilen kann, ohne den Code zu verraten.
- **Konsole:**
  - Beim Start zeigt sie alle LAN-Adressen als `http://<ip>:<port>`, dazu einen **QR-Code** der ersten Adresse und den Kopplungscode.
  - Danach protokolliert sie jeden Tastendruck, jeden Fehler und jeden fehlgeschlagenen Kopplungsversuch.
  - Hinweiszeile: „Press N for a new pairing code“.
- Zweite Instanz oder belegter Port: Die Konsole meldet das verständlich und beendet sich nicht kommentarlos.

### Kopplung und Sicherheit

- **Fester Code:** Beim ersten Start erzeugt die EXE einen zufälligen 6-stelligen Code und speichert ihn in `tapamori-state.json`. Danach bleibt er gleich.
- **Neuer Code:** `N` in der Konsole und Bestätigung mit `Y` erzeugen einen neuen Code und **entkoppeln alle Geräte**. Alle Schlüssel werden gelöscht, und jedes Gerät muss sich neu koppeln. Das ist der Sicherheits-Reset, falls jemand den Code kannte.
- `POST /api/pair` mit richtigem Code liefert einen zufälligen Geräte-Schlüssel (32 Byte, hex). Gespeichert wird er im State und im `localStorage` des Geräts. Beliebig viele Geräte sind möglich.
- **Schutz gegen Durchprobieren:**
  - Nach 5 falschen Codes ist die Kopplung gesperrt.
  - Die Sperre verdoppelt sich mit jeder Runde: 60 s, 2 min, 4 min … bis höchstens 1 h.
  - Der Zähler gilt global, nicht pro IP, und wird nach einer erfolgreichen Kopplung zurückgesetzt.
  - Die Konsole warnt bei jedem Fehlversuch.
- `/api/deck` und `/api/press` verlangen den Header `Authorization: Bearer <token>`. Ohne gültigen Schlüssel antworten sie mit 401, und das UI zeigt wieder die Code-Eingabe.
- Der Server lauscht auf `0.0.0.0:<port>`. Der Standard-Port ist 7878 und lässt sich in der TOML ändern.

### Aktionen (Windows)

| `action` | Felder | Umsetzung |
|---|---|---|
| `launch` | `target`, optional `args` | `ShellExecuteW("open")`: deckt .exe, .lnk, Ordner, URLs und `steam://`-Links ab |
| `hotkey` | `keys` z. B. `"ctrl+shift+esc"`, `"win+d"` | `SendInput`: Modifier drücken, Taste drücken, alles in umgekehrter Reihenfolge loslassen |
| `volume_up` / `volume_down` / `mute` | – | `SendInput` mit `VK_VOLUME_*`; Windows zeigt dabei seine eigene Lautstärkeanzeige |
| `play_pause` / `next` / `previous` | – | `SendInput` mit `VK_MEDIA_*` |
| `lock` | – | `LockWorkStation()` |

- Unbekannte Aktionen oder Tastennamen lehnt die EXE schon beim Laden der Konfiguration ab, nicht erst beim Drücken.
- **Wiederholen beim Halten:** `volume_up` und `volume_down` haben standardmäßig `repeat = true`. Hält man die Taste, schickt das UI etwa alle 150 ms einen weiteren Druck. Alle anderen Aktionen lösen genau einmal aus. Mit `repeat` in der TOML lässt sich das pro Taste überschreiben.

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

- **Aussehen:** dunkler, fast schwarzer Hintergrund. Die Tasten sind abgerundet und haben eine dünne Akzentkante.
- **Rückmeldung beim Drücken:** Die Taste leuchtet kurz auf. Danach zeigt sie kurz grün (ok) oder rot (Fehler, die Meldung steht als Toast darunter).
- **Raster:** Die Spaltenzahl kommt aus der Konfiguration. Passen die Tasten in den Bildschirm, füllen sie ihn. Sind es mehr, scrollt die Seite senkrecht.
- **Symbole:** nur Emoji oder kurzer Text.
- **Offline:** Ist der PC nicht erreichbar, erscheint die Überlagerung „PC offline – reconnecting…“. Das UI prüft alle paar Sekunden neu und macht danach ohne neue Kopplung weiter.
- **Touch:** `touch-action: manipulation`, keine Textauswahl, kein Doppeltipp-Zoom.
- **Zum Home-Bildschirm:** Meta-Tags für Vollbild (`apple-mobile-web-app-capable`) und ein Icon.
- **Grenzen von HTTP:** Die Wake-Lock-API funktioniert ohne HTTPS nicht. Die README empfiehlt deshalb, am iPad die Auto-Sperre abzuschalten.

## Prüfung

- **Automatisch (`cargo test`):**
  - Konfiguration parsen, mit gültigen und fehlerhaften Fällen sowie Zeilennummer im Fehler
  - Tasten-String parsen
  - Kopplung: richtiger Code, falscher Code, Sperre und ihre Verdopplung
  - Neuer Code entkoppelt alle Geräte
  - 401 ohne Schlüssel
  - Fehlerhafte TOML lässt das letzte gültige Deck aktiv
- **Manuell, Ende zu Ende:** EXE auf echtem Windows starten, QR-Code scannen, mit iPad-Safari koppeln und jede Aktion des Beispiel-Decks auslösen. **Der Abschlussbericht nennt ausdrücklich, was auf echtem Windows und echtem iPad getestet wurde und was nicht.**

## Veröffentlichung

- **GitHub Actions bei Tag `v*`:** baut `x86_64-pc-windows-msvc` im Release-Modus und hängt `tapamori.exe` an ein GitHub Release. So kommt jede EXE nachvollziehbar aus dem öffentlichen Code.
- **README (englisch):**
  - Was es ist
  - Download
  - Erster Start (SmartScreen, Firewall, beschreibbarer Ordner)
  - Autostart über `shell:startup`
  - Koppeln und neuer Code
  - Eigene Tasten mit allen Aktionen und Tastennamen
  - Grenzen (HTTP, Admin-Fenster, Auto-Sperre)
  - Lizenzhinweis

## Dem Builder überlassen

- Genaue Crate-Wahl über `axum`, `tokio`, `serde`, `toml`, `windows` und eine kleine QR-Bibliothek hinaus. Für die eingebetteten Web-Dateien reicht vermutlich `include_str!`.
- Genaue Gestaltung im Rahmen von „minimalistisch und leicht futuristisch“
- Liste der unterstützten Tastennamen (mindestens a–z, 0–9, F1–F24, Pfeile, Enter, Esc, Tab, Space, Modifier)
- App-Icon

## Entscheidungen von Claude (vom Auftraggeber bestätigt)

- Einfaches HTTP-POST statt WebSocket in v0.1
- Lautstärke über Medientasten in v0.1; der Schieberegler kommt mit der Audio-API in v0.2
- Konsolenfenster in v0.1, Symbol im Infobereich mit Autostart-Häkchen in v0.2
- Kein HTTPS, das Risiko steht in der README
- Kopplungscode und Geräte-Schlüssel in `tapamori-state.json`, nicht in der TOML
