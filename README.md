# Raku Deck (Linux)

Mischpult und Streaming-Deck für Linux (Arch, Hyprland, PipeWire), bedient per Android-App oder Browser.
Die Windows-Fassung liegt auf dem Zweig `main`.

## Pakete

    sudo pacman -S --needed rustup nodejs wtype playerctl wl-clipboard xdg-utils grim slurp \
        wf-recorder tesseract tesseract-data-deu hyprpicker ffmpeg
    rustup default stable

Nötig sind außerdem PipeWire mit `pipewire-pulse` und Hyprland. Fehlt ein Programm, meldet Raku Deck,
welches Paket es braucht.

## Starten

    node android/build.mjs
    cargo build --release
    target/release/raku-deck

Diese Reihenfolge ist wichtig: Das APK wird in das Programm eingebettet und von ihm zum Download angeboten.
Das fertige APK liegt im Repository; `node android/build.mjs` braucht es nur nach Änderungen an der App
oder an `web/` (siehe Android-App).

Die Bedienseite öffnet sich am PC. **⚙ > System > Tablet verbinden** zeigt zwei QR-Codes: Code 1 lädt die App aufs Tablet,
Code 2 wird in der App gescannt. Tasten legst du am PC mit dem Stift ✏️ oben rechts an; ein Rechtsklick auf eine Taste öffnet sie direkt zum Bearbeiten.
Dort gibt es eine Live-Vorschau, Aktionen nach Gruppen mit Suche und das Aufnehmen von Tastenkombinationen.
Die Einstellungen (⚙) haben eine Suche über alle Bereiche.

Ohne QR-Code: In der App **Im Netzwerk suchen** antippen und den PC wählen. Am PC erscheint dann „Erlauben / Ablehnen“
(ist die PC-Seite zu, öffnet Raku Deck sie). Die Suche läuft über UDP-Port 7271 und verrät nur Name und Port, nie den Schlüssel.
Es gibt immer nur eine offene Anfrage; nach einer Ablehnung wartet das Gerät 10 Sekunden.

Im Bearbeiten-Modus lassen sich Tasten auf beliebige Plätze ziehen (auch am Tablet). Die Aktion **Ordner** macht
aus einer Taste ein eigenes Menü: Tasten darauf ziehen legt sie hinein, ein Tipp öffnet es.

**Mit dem System starten** (⚙ > System) legt den systemd-Dienst `~/.config/systemd/user/raku-deck.service` an.
Er startet mit der grafischen Sitzung (Hyprland unter uwsm). Ohne uwsm geht auch `exec-once = raku-deck --autostart`
in der Hyprland-Konfiguration.

## Raku-Mikrofon

Raku Deck legt ein virtuelles Mikrofon **„Raku-Mikrofon“** an, solange **Auspiepen > Raku-Mikrofon** oder
**Soundboard > Ins Raku-Mikrofon spielen** an ist. Wähle es in Discord, OBS und Spielen als Mikrofon.
Hinein laufen deine Stimme und die Sounds; PipeWire mischt sie. Beim Beenden verschwindet es wieder.

Die Taste **Auspiepen** wirkt, solange sie gehalten wird. Ohne Raku-Mikrofon wird das Mikrofon stumm.
Mit Raku-Mikrofon läuft die Stimme verzögert, und beim Drücken verschwindet auch, was kurz davor gesagt wurde.
Aufgezeichnet wird nichts, die Verzögerung liegt nur im Arbeitsspeicher. Ist Auspiepen aus, aber
„Ins Raku-Mikrofon spielen“ an, kommt die Stimme ohne Verzögerung durch.

## Zwischenablage und Aufnahmen

**Text einfügen** setzt einen gespeicherten Text ins aktive Fenster. Ein **Merkplatz** merkt sich beim Halten das gerade
Kopierte und fügt es beim Tippen ein (nur Text). **Aufnahme** macht Bildschirmfotos (Bereich, Bildschirm, Fenster),
Videos und GIFs (zweiter Druck beendet), erkennt Text in einem Bereich und holt Farben vom Bildschirm.
Bilder landen in `~/Pictures/Screenshots` und in der Zwischenablage. Unter **Einstellungen > Deck > Fertige Ordner**
gibt es für beides einen fertigen Ordner. Gemerktes liegt unverschlüsselt in `~/.local/share/raku-deck/clips.json`
und geht nicht ans Tablet.

**Hochladen** übernimmt ein eigener **Upload-Befehl** (⚙ > OBS und Clips, nur am PC einstellbar). Er bekommt den
Dateipfad als letztes Argument; was er ausgibt, landet als Link in der Zwischenablage. Zugangsdaten gehören in
das Skript, nicht ins Deck. Ein Beispiel für Nextcloud:

    #!/bin/sh
    # ~/bin/hochladen.sh, ausführbar machen mit chmod +x
    set -e
    name=$(basename "$1")
    curl -sf -u "benutzer:app-passwort" -T "$1" "https://cloud.example.org/remote.php/dav/files/benutzer/screenshots/$name"
    curl -sf -u "benutzer:app-passwort" -H "OCS-APIRequest: true" \
        -d "path=/screenshots/$name&shareType=3" \
        "https://cloud.example.org/ocs/v2.php/apps/files_sharing/api/v1/shares?format=json" \
        | sed -n 's/.*"url":"\([^"]*\)".*/\1/p' | sed 's/\\//g'

## Clips

Die Taste **OBS-Clip speichern** sichert die letzten 15 s, 30 s, 1 min oder 3 min als MP4 im Aufnahme-Ordner von OBS
(`Clip JJJJ-MM-TT HH-MM-SS (30 s).mp4`). Dafür muss OBS laufen. Sobald das Deck eine Clip-Taste hat, stellt es den
Replay-Puffer von OBS auf 3 Minuten und startet ihn. Läuft er schon kürzer, meldet es das nur. Der Clip wird mit
ffmpeg ohne Neukodieren zugeschnitten (am Schlüsselbild davor, also eher etwas länger) und danach mit dem
Upload-Befehl hochgeladen. Abschalten unter **Einstellungen > OBS und Clips**. Einen fertigen Ordner gibt es dort auch.

Die Taste **OBS-Virtual-Cam an/aus** schaltet die virtuelle Kamera von OBS ein und aus; sie leuchtet, solange die
Kamera läuft. Auch im OBS-Bereich der Seite gibt es dafür eine Kachel.

## Noch nicht unter Linux

- **Equalizer**: ausgeblendet. Alte EQ-Tasten laden weiter und melden das beim Drücken.
- **Soundpad**: entfällt; das Soundboard spielt selbst ins Raku-Mikrofon. Alte Soundpad-Tasten melden das.
- ShareX-Aufgaben ohne Gegenstück (scrollende Aufnahme, an den Bildschirm heften, Verlauf).

## Android-App

`android/build.mjs` lädt beim ersten Mal rund 400 MB Werkzeuge nach `~/.cache/raku-deck-build`.
Für ein Update dort `VERSION.code` erhöhen und danach das Programm bauen: Ab Version 1.3 zeigt die App beim
Verbinden **App aktualisieren** an, lädt das neue APK vom PC und übergibt es dem Android-Installer.

Die App zeigt die Oberfläche aus ihrem APK. Änderungen an `web/` erreichen das Tablet also erst mit einem neuen APK.

`android/signing/` enthält den Signaturschlüssel. Gut aufheben und nicht veröffentlichen: Ohne ihn
nimmt Android keine Updates an, die App müsste dann neu installiert werden. Er liegt nicht im Repository.
Kommst du von Windows, kopiere den Ordner von dort hierher. Ohne Schlüssel bricht das Bauskript ab;
`node android/build.mjs --neuer-schluessel` legt nur auf ausdrücklichen Wunsch einen neuen an.

## Daten

Alles liegt in `~/.local/share/raku-deck` (bzw. `$XDG_DATA_HOME/raku-deck`). Eine `deck.json` von Windows
lässt sich hineinkopieren; Gerätekennungen von Windows werden dabei auf „Standardgerät“ zurückgesetzt.

- `deck.json`: Tasten, Port, geheimer Schlüssel und Upload-Befehl. Schlüssel ändern: Datei bei beendeter App bearbeiten.
- `sounds/`: Dateien für das Soundboard (mp3, wav, ogg, flac, m4a)
- `images/`: Bilder der Tasten. Unbenutzte werden beim Start gelöscht.

## Sicherheit

Wer den Schlüssel hat, kann die gespeicherten Tasten auslösen und ausblenden,
Geräte wählen und Einstellungen ändern. Neue Tasten anlegen, beliebige Programme
starten, Tastenkombinationen senden oder den Upload-Befehl ändern geht nur vom PC selbst.
Die Verbindung ist unverschlüsseltes HTTP, also nur im eigenen Netz benutzen.

## Aufbau

- `src/pulse.rs`: Verbindung zu pipewire-pulse: Geräte, App-Ströme, Lautstärke, Module, Pegel
- `src/audio.rs`: Mischpult
- `src/appinfo.rs`: Name, Symbol und Farbe der Apps (aus .desktop-Dateien und dem Icon-Thema)
- `src/rakumic.rs`: Raku-Mikrofon (Null-Sink plus Remap-Source)
- `src/censor.rs`: Auspiepen, verzögerte Stimme mit Piep
- `src/monitor.rs`: Sich selbst hören (Loopback)
- `src/obs.rs`: OBS (obs-websocket v5), Replay-Puffer
- `src/clip.rs`: Clips zuschneiden (ffmpeg, ohne Neukodieren)
- `src/video.rs`: GIF-Hintergründe in Videos umwandeln (ffmpeg)
- `src/sysmon.rs`: System-Monitor (misst nur, solange er offen ist; NVIDIA über NVML)
- `src/autostart.rs`: Mit dem System starten (systemd --user)
- `src/actions.rs`: Tasten (wtype), Medien (playerctl), Programme, Sounds
- `src/clipboard.rs`: Zwischenablage (wl-clipboard)
- `src/shot.rs`: Aufnahmen und Hochladen
- `src/tools.rs`: Externe Programme starten, fehlende Pakete nennen
- `src/images.rs`: Bilder für Tasten
- `src/discovery.rs`: Antwort auf die Suche der App im WLAN
- `src/pairing.rs`: Verbinden per Freigabe am PC
- `src/main.rs`: Webserver und Konfiguration
- `web/`: Oberfläche, steckt im Programm und im APK
- `web/i18n.js`: Übersetzungen; `node check-i18n.mjs` meldet fehlende Texte
- `android/`: Android-Hülle mit QR-Scanner (Java) und Bauskript

Zum Testen: `RAKU_DATA`, `RAKU_BIND`, `RAKU_NO_BROWSER`, `RAKU_AUTOSTART_DIR` (Umgebungsvariablen).
Tests, die PipeWire, Wayland oder die Grafikkarte brauchen, laufen mit `cargo test -- --include-ignored --test-threads=1`.
