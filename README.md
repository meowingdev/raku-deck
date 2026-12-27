# Raku Deck

Mischpult und Streaming-Deck für Windows, bedient per Android-App oder Browser.

## Starten

    node android/build.mjs
    cargo build --release
    target\release\raku-deck.exe

Diese Reihenfolge ist wichtig: Das APK wird in die exe eingebettet und von ihr zum Download angeboten.

Die Bedienseite öffnet sich am PC. **⚙ > System > Tablet verbinden** zeigt zwei QR-Codes: Code 1 lädt die App aufs Tablet,
Code 2 wird in der App gescannt. Tasten legst du am PC mit dem Stift ✏️ oben rechts an; ein Rechtsklick auf eine Taste öffnet sie direkt zum Bearbeiten.
Dort gibt es eine Live-Vorschau, Aktionen nach Gruppen mit Suche und das Aufnehmen von Tastenkombinationen.
Die Einstellungen (⚙) haben eine Suche über alle Bereiche.

Ohne QR-Code: In der App **Im Netzwerk suchen** antippen und den PC wählen. Am PC erscheint dann „Erlauben / Ablehnen“
(ist die PC-Seite zu, öffnet Raku Deck sie). Die Suche läuft über UDP-Port 7271 und verrät nur Name und Port, nie den Schlüssel.
Es gibt immer nur eine offene Anfrage; nach einer Ablehnung wartet das Gerät 10 Sekunden.

Im Bearbeiten-Modus lassen sich Tasten auf beliebige Plätze ziehen (auch am Tablet). Die Aktion **Ordner** macht
aus einer Taste ein eigenes Menü: Tasten darauf ziehen legt sie hinein, ein Tipp öffnet es.

## Zwischenablage und ShareX

**Text einfügen** setzt einen gespeicherten Text ins aktive Fenster. Ein **Merkplatz** merkt sich beim Halten das gerade
Kopierte und fügt es beim Tippen ein (nur Text). **ShareX** löst Aufnahmen und Werkzeuge aus. Unter
**Einstellungen > Deck > Fertige Ordner** gibt es für beides einen fertigen Ordner. Gemerktes liegt unverschlüsselt in
`%APPDATA%\raku-deck\clips.json` und geht nicht ans Tablet.

## Clips

Die Taste **OBS-Clip speichern** sichert die letzten 15 s, 30 s, 1 min oder 3 min als MP4 im Aufnahme-Ordner von OBS
(`Clip JJJJ-MM-TT HH-MM-SS (30 s).mp4`). Dafür muss OBS laufen. Sobald das Deck eine Clip-Taste hat, stellt es den
Replay-Puffer von OBS auf 3 Minuten und startet ihn. Läuft er schon kürzer, meldet es das nur. Der Clip wird ohne
Neukodieren zugeschnitten und danach über ShareX hochgeladen, an dessen Dateiziel (z. B. Nextcloud, Link in der
Zwischenablage). Abschalten unter **Einstellungen > OBS und Clips**. Einen fertigen Ordner gibt es dort auch.

Die Taste **OBS-Virtual-Cam an/aus** schaltet die virtuelle Kamera von OBS ein und aus; sie leuchtet, solange die
Kamera läuft. Auch im OBS-Bereich der Seite gibt es dafür eine Kachel.

## Auspiepen

Die Taste **Auspiepen** wirkt, solange sie gehalten wird. Ohne weitere Einrichtung wird das Mikrofon stumm.
Mit **Einstellungen > Auspiepen > Raku-Mikrofon** läuft die Stimme verzögert über das virtuelle Mikrofon von Steam
(„Microphone (Steam Streaming Microphone)“, in Discord/OBS auswählen). Dann verschwindet auch, was kurz
vor dem Drücken gesagt wurde. Aufgezeichnet wird nichts, die Verzögerung liegt nur im Arbeitsspeicher.

## Android-App

`android/build.mjs` lädt beim ersten Mal rund 400 MB Werkzeuge nach `%LOCALAPPDATA%\raku-deck-build`.
Für ein Update dort `VERSION.code` erhöhen und danach die exe bauen: Ab Version 1.3 zeigt die App beim
Verbinden **App aktualisieren** an, lädt das neue APK vom PC und übergibt es dem Android-Installer.

`android/signing/` enthält den Signaturschlüssel. Gut aufheben und nicht veröffentlichen: Ohne ihn
nimmt Android keine Updates an, die App müsste dann neu installiert werden.

## Daten

Alles liegt in `%APPDATA%\raku-deck`:

- `deck.json`: Tasten, Port und geheimer Schlüssel. Schlüssel ändern: Datei bei beendeter App bearbeiten.
- `sounds\`: Dateien für das Soundboard (mp3, wav, ogg, flac, m4a)
- `images\`: Bilder der Tasten. Unbenutzte werden beim Start gelöscht.
- `eq-backup\`: Kopie der Equalizer-APO-`config.txt` vor der ersten Änderung jeder Sitzung

## Sicherheit

Wer den Schlüssel hat, kann die gespeicherten Tasten auslösen und ausblenden,
Geräte wählen und Einstellungen ändern. Neue Tasten anlegen, beliebige Programme
starten oder Tastenkombinationen senden geht nur vom PC selbst. Die Verbindung ist unverschlüsseltes
HTTP, also nur im eigenen Netz benutzen.

## Aufbau

- `src/audio.rs`: Lautstärke und Pegel (WASAPI)
- `src/eq.rs`: Equalizer APO
- `src/obs.rs`: OBS (obs-websocket v5), Replay-Puffer
- `src/clip.rs`: Clips zuschneiden (Media Foundation, ohne Neukodieren)
- `src/eqeditor.rs`: Configuration Editor von Equalizer APO neu starten
- `src/appinfo.rs`: Name, Symbol und Farbe der Apps
- `src/soundpad.rs`: Sounds ins Mikrofon, über die Fernsteuerung von Soundpad
- `src/censor.rs`: Raku-Mikrofon, verzögerte Stimme mit Piep
- `src/monitor.rs`: Sich selbst hören
- `src/video.rs`: GIF-Hintergründe in Videos umwandeln (Media Foundation)
- `src/sysmon.rs`: System-Monitor (misst nur, solange er offen ist)
- `src/autostart.rs`: Mit Windows starten
- `src/actions.rs`: Tasten, Programme, Sounds
- `src/clipboard.rs`: Zwischenablage und ShareX
- `src/images.rs`: Bilder für Tasten
- `src/discovery.rs`: Antwort auf die Suche der App im WLAN
- `src/pairing.rs`: Verbinden per Freigabe am PC
- `src/main.rs`: Webserver und Konfiguration
- `web/`: Oberfläche, steckt in der exe und im APK
- `web/i18n.js`: Übersetzungen; `node check-i18n.mjs` meldet fehlende Texte
- `android/`: Android-Hülle mit QR-Scanner (Java) und Bauskript

Zum Testen: `RAKU_DATA`, `RAKU_EQ_DIR`, `RAKU_BIND`, `RAKU_NO_BROWSER`, `RAKU_SOUNDPAD_PIPE` (Umgebungsvariablen).
