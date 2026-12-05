//! UI language (English, German). The English text is the key: code writes
//! `tr("No signal")` or `trf("Back {} s", &[&n])`, and German looks the text
//! up in [`german`]. A test scans the sources so that every `tr`/`trf` text
//! has a German entry. The log stays English (it's for troubleshooting).

use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    De,
}

static LANG: AtomicU8 = AtomicU8::new(0);

/// Values of `[display] language`.
pub const AUTO: &str = "auto";
pub const SETTINGS: [&str; 3] = [AUTO, "en", "de"];

pub fn set(l: Lang) {
    LANG.store(l as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == Lang::De as u8 { Lang::De } else { Lang::En }
}

/// The language a setting stands for ("auto" follows the system).
pub fn resolve(setting: &str) -> Lang {
    match setting {
        "de" => Lang::De,
        "en" => Lang::En,
        _ => system(),
    }
}

/// German if the system's language is German, else English.
pub fn system() -> Lang {
    match sys_locale::get_locale() {
        Some(l) if l.to_ascii_lowercase().starts_with("de") => Lang::De,
        _ => Lang::En,
    }
}

/// Name of a language in itself, for the language menu.
pub fn native_name(l: Lang) -> &'static str {
    match l {
        Lang::En => "English",
        Lang::De => "Deutsch",
    }
}

/// Translate a UI text (English in, current language out).
pub fn tr(en: &'static str) -> &'static str {
    match lang() {
        Lang::En => en,
        Lang::De => german(en).unwrap_or(en),
    }
}

/// Translate a template and fill its `{}` placeholders in order.
pub fn trf(en: &'static str, args: &[&dyn Display]) -> String {
    fill(tr(en), args)
}

fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    let mut args = args.iter();
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        if let Some(a) = args.next() {
            out.push_str(&a.to_string());
        }
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// A number with `decimals` decimals, with a decimal comma in German.
pub fn num(x: f64, decimals: usize) -> String {
    num_in(lang(), x, decimals)
}

fn num_in(l: Lang, x: f64, decimals: usize) -> String {
    let s = format!("{x:.decimals$}");
    if l == Lang::De { s.replace('.', ",") } else { s }
}

/// A number written as short as possible (0.25, 5), with a decimal comma in
/// German.
pub fn num_short(x: f64) -> String {
    let s = format!("{x}");
    if lang() == Lang::De { s.replace('.', ",") } else { s }
}

#[cfg(test)]
fn num_short_in(l: Lang, x: f64) -> String {
    let s = format!("{x}");
    if l == Lang::De { s.replace('.', ",") } else { s }
}

/// Status texts that come from the recorder (English there), translated
/// piece by piece.
pub fn status(s: &str) -> String {
    status_in(lang(), s)
}

fn status_in(l: Lang, s: &str) -> String {
    if l == Lang::En {
        return s.to_owned();
    }
    const PARTS: [(&str, &str); 39] = [
        ("connection lost, retrying", "Verbindung verloren, neuer Versuch"),
        ("connecting", "verbindet"),
        (" (measured ", " (gemessen "),
        ("unsupported format ", "nicht unterstütztes Format "),
        (" is larger than supported", " ist größer als unterstützt"),
        ("encoder error: ", "Kodierfehler: "),
        (" synthetic ", " generiert "),
        ("NDI runtime not available", "NDI-Laufzeit nicht verfügbar"),
        ("camera not connected", "Kamera nicht angeschlossen"),
        ("no access to the camera", "kein Zugriff auf die Kamera"),
        ("allow Jury Replay in System Settings → Privacy & Security → Camera", "Jury Replay erlauben unter Systemeinstellungen → Datenschutz & Sicherheit → Kamera"),
        ("allow desktop apps in Settings → Privacy & security → Camera", "Desktop-Apps erlauben unter Einstellungen → Datenschutz und Sicherheit → Kamera"),
        ("camera in use by another program", "Kamera wird von einem anderen Programm benutzt"),
        ("camera offers no usable picture format", "Kamera bietet kein verwendbares Bildformat"),
        ("camera error: ", "Kamerafehler: "),
        ("capture stopped", "Aufnahme angehalten"),
        ("the device didn't respond", "das Gerät hat nicht geantwortet"),
        (" fps", " fps"),
        // Network streams
        ("server not reachable", "Server nicht erreichbar"),
        ("can't connect (check the address and that the sender is running)", "keine Verbindung (Adresse prüfen und ob der Sender läuft)"),
        ("no answer from the server", "keine Antwort vom Server"),
        ("stream not found on the server", "Stream auf dem Server nicht gefunden"),
        ("the server wants a user name and password", "der Server verlangt Benutzername und Passwort"),
        ("this kind of address isn't supported", "diese Art von Adresse wird nicht unterstützt"),
        ("the server sent something that isn't a video stream", "der Server sendet keinen Videostream"),
        ("stream has no video", "Stream enthält kein Video"),
        ("stream ended", "Stream beendet"),
        ("can't decode the video", "Video kann nicht dekodiert werden"),
        ("can't convert the picture", "Bild kann nicht umgewandelt werden"),
        ("stream error: ", "Stream-Fehler: "),
        ("the receiver stopped, starting it again", "der Empfang ist ausgefallen, startet neu"),
        ("waiting for the sender on port ", "warte auf den Sender an Port "),
        ("the sender stopped", "der Sender hat aufgehört"),
        (" is used by another program", " wird von einem anderen Programm benutzt"),
        // "port 9001 is used …" (after the line above that also has "port ")
        ("port ", "Port "),
        // IP cameras (ONVIF)
        ("camera not reachable", "Kamera nicht erreichbar"),
        ("wrong user name or password", "falscher Benutzername oder falsches Passwort"),
        ("camera offers no video stream", "Kamera bietet keinen Videostream"),
        ("camera answered unexpectedly", "Kamera hat unerwartet geantwortet"),
    ];
    let mut out = s.to_owned();
    for (en, de) in PARTS {
        out = out.replace(en, de);
    }
    // "30.00 fps" → "30,00 fps"
    let mut chars: Vec<char> = out.chars().collect();
    for i in 1..chars.len().saturating_sub(1) {
        if chars[i] == '.' && chars[i - 1].is_ascii_digit() && chars[i + 1].is_ascii_digit() {
            chars[i] = ',';
        }
    }
    chars.into_iter().collect()
}

/// The German table. Typographic quotes („…“) as usual in German.
fn german(en: &str) -> Option<&'static str> {
    Some(match en {
        // Jury screen
        "NDI couldn't be loaded, so the cameras can't be received.\nInstall Jury Replay again, then start it again." => {
            "NDI konnte nicht geladen werden, daher kommen keine Kamerabilder an.\nJury Replay neu installieren, dann neu starten."
        }
        "No cameras are set up yet.\nClick the gear (bottom right) to choose them." => {
            "Noch keine Kameras eingerichtet.\nZum Auswählen unten rechts auf das Zahnrad klicken."
        }
        "No signal" => "Kein Signal",
        "No recording at this time" => "Keine Aufnahme zu diesem Zeitpunkt",
        "Waiting for picture" => "Warte auf Bild",
        "LIVE" => "LIVE",
        "REPLAY  {}" => "WIEDERHOLUNG  {}",
        "Paused" => "Angehalten",
        "Playing in slow motion ({}×)" => "Wiedergabe in Zeitlupe ({}×)",
        "Playing" => "Wiedergabe",
        "Settings" => "Einstellungen",
        "Timeline" => "Zeitleiste",
        "Click or press Esc to see all cameras" => "Anklicken oder Esc drücken für alle Kameras",
        "Click to enlarge" => "Zum Vergrößern anklicken",
        "now" => "jetzt",
        "Back {} s" => "{} s zurück",
        "Forward {} s" => "{} s vor",
        "Slow motion {}×" => "Zeitlupe {}×",
        "Live" => "Live",
        "Pause" => "Pause",
        "Play" => "Abspielen",

        // Actions and keys
        "Back" => "Zurück",
        "Forward" => "Vor",
        "Play / pause" => "Abspielen / Pause",
        "Slow motion on/off" => "Zeitlupe an/aus",
        "Step one frame back" => "Ein Bild zurück",
        "Step one frame forward" => "Ein Bild vor",
        "Enlarge camera {}" => "Kamera {} vergrößern",
        "Show all cameras" => "Alle Kameras zeigen",
        "Space" => "Leertaste",
        "Left arrow" => "Pfeil links",
        "Right arrow" => "Pfeil rechts",
        "Up arrow" => "Pfeil hoch",
        "Down arrow" => "Pfeil runter",

        // Camera names
        "Test camera {}" => "Testkamera {}",
        "Camera {}" => "Kamera {}",

        // Settings panel
        "Done" => "Fertig",
        "Changes are saved when you leave the settings. On the jury screen on the left only the mouse works meanwhile: keys and the jog wheel are off until the settings are closed." => {
            "Änderungen werden beim Schließen gespeichert. In der Jury-Ansicht links geht solange nur die Maus: Tasten und Jog-Rad sind aus, bis die Einstellungen geschlossen sind."
        }
        "Inputs" => "Eingänge",
        "Buffer" => "Puffer",
        "Controls" => "Bedienung",
        "Display" => "Anzeige",
        "Diagnostics" => "Diagnose",
        "Input or buffer changes are waiting." => "Änderungen an Eingängen oder Puffer stehen aus.",
        "Applying them restarts recording and clears the buffer." => "Übernehmen startet die Aufnahme neu und leert den Puffer.",
        "Apply now" => "Jetzt übernehmen",
        "Undo these changes" => "Änderungen verwerfen",
        "Apply input and buffer changes?" => "Änderungen an Eingängen und Puffer übernehmen?",
        "Applying restarts recording and clears the buffer." => "Übernehmen startet die Aufnahme neu und leert den Puffer.",
        "Apply and close" => "Übernehmen und schließen",
        "Discard them and close" => "Verwerfen und schließen",
        "Keep editing" => "Weiter bearbeiten",
        "{} now does “{}” (it was “{}”)." => "{} löst jetzt „{}“ aus (vorher „{}“).",
        "{} now does “{}”." => "{} löst jetzt „{}“ aus.",

        // Inputs tab
        "NDI sources on the network: {} (the list updates by itself)" => "NDI-Quellen im Netzwerk: {} (die Liste aktualisiert sich selbst)",
        "NDI isn't available: {}. Cameras on this computer, network streams and test cameras still work." => {
            "NDI ist nicht verfügbar: {}. Kameras an diesem Computer, Netzwerk-Streams und Testkameras funktionieren weiterhin."
        }
        "Cameras on this computer: {}" => "Kameras an diesem Computer: {}",
        "Cameras on this computer" => "Kameras an diesem Computer",
        "NDI sources" => "NDI-Quellen",
        "Network stream (RTSP, SRT, RTMP)" => "Netzwerk-Stream (RTSP, SRT, RTMP)",
        "Address" => "Adresse",
        "SRT sender (phone, encoder) sends to this computer" => "SRT-Sender (Handy, Encoder) sendet an diesen Computer",
        "Port" => "Port",
        "IP cameras on the network (ONVIF): {}" => "IP-Kameras im Netzwerk (ONVIF): {}",
        "IP cameras (ONVIF)" => "IP-Kameras (ONVIF)",
        "{} (IP camera)" => "{} (IP-Kamera)",
        "User name" => "Benutzername",
        "Password" => "Passwort",
        "Connect" => "Verbinden",
        "Asking the camera…" => "Kamera wird gefragt …",
        "The camera's login, as set in its web page. Jury Replay then asks it for its video stream." => {
            "Die Anmeldung der Kamera, wie auf ihrer Webseite eingestellt. Jury Replay fragt sie dann nach ihrem Videostream."
        }
        "In the sender (e.g. Larix Broadcaster on a phone), enter one of these addresses:" => {
            "Im Sender (z. B. Larix Broadcaster auf dem Handy) eine dieser Adressen eintragen:"
        }
        "This computer isn't connected to a network." => "Dieser Computer ist mit keinem Netzwerk verbunden.",
        "Slot {} waits on the same port. Give each slot its own port." => {
            "Platz {} wartet auf demselben Port. Jedem Platz einen eigenen Port geben."
        }
        "The address starts with rtsp://, srt:// or rtmp://" => "Die Adresse beginnt mit rtsp://, srt:// oder rtmp://",
        "{} (not connected)" => "{} (nicht angeschlossen)",
        "This camera is also chosen for slot {}. A camera can only feed one slot." => {
            "Diese Kamera ist auch für Platz {} gewählt. Eine Kamera kann nur einen Platz versorgen."
        }
        "NDI® is a registered trademark of Vizrt NDI AB." => "NDI® ist eine eingetragene Marke der Vizrt NDI AB.",

        // Updates
        "The update couldn't be installed: {}" => "Das Update konnte nicht installiert werden: {}",
        "Jury Replay {} is available." => "Jury Replay {} ist verfügbar.",
        "Installing restarts Jury Replay. The recorded footage is lost. Don't do it during a meet." => {
            "Die Installation startet Jury Replay neu. Die Aufnahmen gehen verloren. Nicht während eines Wettkampfs installieren."
        }
        "Install and restart" => "Installieren und neu starten",
        "Not now" => "Jetzt nicht",
        "Try again…" => "Erneut versuchen…",
        "Install update…" => "Update installieren…",
        "Downloading Jury Replay {}…" => "Jury Replay {} wird geladen…",
        "{} of {} MB" => "{} von {} MB",
        "{} MB" => "{} MB",
        "Installed. Jury Replay starts again…" => "Installiert. Jury Replay startet neu…",
        "Updates" => "Updates",
        "not available in this copy" => "in dieser Kopie nicht verfügbar",
        "checking…" => "wird geprüft…",
        "up to date" => "aktuell",
        "couldn't check (no internet connection?)" => "Prüfen nicht möglich (keine Internetverbindung?)",
        "version {} is available (see the top of the settings)" => "Version {} ist verfügbar (siehe oben in den Einstellungen)",
        "downloading…" => "wird geladen…",
        "installing failed: {}" => "Installation fehlgeschlagen: {}",
        "starting again…" => "startet neu…",
        "Check now" => "Jetzt prüfen",
        "Camera slot {}" => "Kameraplatz {}",
        "Enabled" => "Aktiv",
        "Source" => "Quelle",
        "None" => "Keine",
        "Test camera (generated)" => "Testkamera (erzeugt)",
        "{} (not on the network)" => "{} (nicht im Netzwerk)",
        "Label" => "Bezeichnung",
        "Sync offset" => "Versatz",
        "delay this camera's timing to line it up" => "verzögert diese Kamera, damit sie synchron ist",
        "Not recording: {}" => "Keine Aufnahme: {}",
        " · signal lost {}× so far" => " · Signal bisher {}× verloren",
        "Recording: {} · {} fps · {} s in buffer · dropped {}{}" => "Aufnahme: {} · {} fps · {} s im Puffer · verworfen {}{}",
        "No signal ({}){}" => "Kein Signal ({}){}",
        "Restarted {}× after an internal error; see the log." => "Nach einem internen Fehler {}× neu gestartet; siehe Protokoll.",
        "Starts when you apply the changes." => "Startet, sobald die Änderungen übernommen sind.",
        "Not used." => "Nicht belegt.",

        // Buffer tab
        "Buffer length" => "Pufferlänge",
        "JPEG quality" => "JPEG-Qualität",
        "Higher quality uses more memory per second of footage. 85 is the tested default." => {
            "Höhere Qualität braucht mehr Speicher pro Sekunde. 85 ist der getestete Standardwert."
        }
        "Memory estimate" => "Speicherbedarf (geschätzt)",
        "Camera" => "Kamera",
        "Format used for the estimate" => "Format für die Schätzung",
        "Buffer + cache" => "Puffer + Cache",
        "{}×{} at {} fps{}" => "{}×{} mit {} fps{}",
        " (assumed)" => " (angenommen)",
        "{} GB" => "{} GB",
        "Total ≈ {} GB of RAM" => "Gesamt ≈ {} GB RAM",
        "This computer can't spare the memory for the whole length ({} GB installed): the buffer will hold less than set. Use a shorter buffer or a lower quality." => {
            "Dieser Computer hat nicht genug Speicher für die ganze Länge übrig ({} GB eingebaut): Der Puffer hält weniger als eingestellt. Kürzeren Puffer oder geringere Qualität wählen."
        }
        "Leaves little memory for anything else ({} GB installed)." => "Lässt wenig Speicher für anderes übrig ({} GB eingebaut).",
        "This computer has {} GB." => "Dieser Computer hat {} GB.",
        "The buffer's memory fills up during the first pass through the window and then stays level. A source that switches to a higher frame rate, or pictures that need more room than estimated, grow the buffer automatically (keeping the footage)." => {
            "Der Puffer füllt sich beim ersten Durchlauf und bleibt dann gleich groß. Eine Quelle mit höherer Bildrate oder Bilder, die mehr Platz brauchen als geschätzt, vergrößern den Puffer automatisch (die Aufnahmen bleiben erhalten)."
        }
        "This program uses {} GB right now." => "Dieses Programm belegt gerade {} GB.",

        // Controls tab
        "Jump back / forward" => "Sprung zurück / vor",
        "Slow motion speed" => "Zeitlupen-Tempo",
        "At the live edge" => "Am Live-Ende",
        "Return to live when playback catches up" => "Zu Live wechseln, wenn die Wiedergabe aufholt",
        "At the oldest footage" => "Bei den ältesten Aufnahmen",
        "Return to live when the picture drops out of the buffer" => "Zu Live wechseln, wenn das Bild aus dem Puffer fällt",
        "Off: playback goes on from the oldest footage." => "Aus: Die Wiedergabe läuft ab den ältesten Aufnahmen weiter.",
        "When idle" => "Ohne Bedienung",
        "Return to live after" => "Zu Live wechseln nach",
        "without input" => "ohne Eingabe",
        "Keys" => "Tasten",
        "Reset all keys to defaults" => "Alle Tasten zurücksetzen",
        "All keys are back to their defaults." => "Alle Tasten sind wieder auf Standard.",
        "Click a key to remove it, or “Add key” and press the new key. Mouse and on-screen buttons always work." => {
            "Taste anklicken zum Entfernen, oder „Taste hinzufügen“ und die neue Taste drücken. Maus und Bildschirmknöpfe funktionieren immer."
        }
        "Click to remove" => "Anklicken zum Entfernen",
        "Press a key…" => "Taste drücken …",
        "Cancel" => "Abbrechen",
        "Add key" => "Taste hinzufügen",
        "No key: {} (still works with the mouse where there's a button)." => "Ohne Taste: {} (per Maus bedienbar, wo es einen Knopf gibt).",

        // Display tab
        "Language" => "Sprache",
        "Automatic ({})" => "Automatisch ({})",
        "Automatic follows the system language. Applies at once." => "Automatisch folgt der Systemsprache. Wirkt sofort.",
        "Full screen" => "Vollbild",
        "Fill the whole screen. Applies at once." => "Füllt den ganzen Bildschirm. Wirkt sofort.",
        "Monitor" => "Monitor",
        "0 = where the window opens; 1, 2 … in the system's order. Applies at the next start." => {
            "0 = wo das Fenster aufgeht; 1, 2 … in der Reihenfolge des Systems. Wirkt beim nächsten Start."
        }
        "Settings PIN" => "PIN für Einstellungen",
        "Leave empty for no PIN. Keeps curious hands out; it's not a password." => {
            "Leer lassen für keine PIN. Hält Neugierige fern; ist kein Passwort."
        }

        // Diagnostics tab
        "NDI" => "NDI",
        "Memory" => "Speicher",
        "not available on this system" => "auf diesem System nicht verfügbar",
        "CPU" => "CPU",
        "{} % of {} cores" => "{} % von {} Kernen",
        "Screen updates" => "Bildschirm",
        "{} per second" => "{} pro Sekunde",
        "Config file" => "Einstellungsdatei",
        "Version" => "Version",
        "Log file" => "Protokolldatei",
        "Show the log folder" => "Protokollordner zeigen",
        "none (couldn't create one; see the terminal output)" => "keine (konnte nicht angelegt werden; siehe Terminalausgabe)",
        "Camera {} (slot {})" => "Kamera {} (Platz {})",
        "{} fps   encode {} ms   drops: queue {} source {}   thinned {}" => "{} fps   Kodieren {} ms   verworfen: Warteschlange {} Quelle {}   ausgedünnt {}",
        "buffer {} s   {} of {} MB   cache {} MB" => "Puffer {} s   {} von {} MB   Cache {} MB",
        "signal ok" => "Signal ok",
        "NO SIGNAL" => "KEIN SIGNAL",
        "{}   lost {}×   buffer grown {}×   encode errors {}" => "{}   verloren {}×   Puffer vergrößert {}×   Kodierfehler {}",
        "holds {} of {} s (still filling, or the buffer is full)" => "enthält {} von {} s (füllt sich noch, oder der Puffer ist voll)",
        "restarted {}× after internal errors; last: {}" => "nach internen Fehlern {}× neu gestartet; zuletzt: {}",
        "No inputs are recording." => "Keine Eingänge nehmen auf.",

        // PIN prompt
        "Enter the PIN to open the settings." => "PIN eingeben, um die Einstellungen zu öffnen.",
        "Wrong PIN. One moment …" => "Falsche PIN. Einen Moment …",
        "Wrong PIN. Try again." => "Falsche PIN. Bitte erneut versuchen.",
        "Open" => "Öffnen",

        // Quit confirmation
        "Quit Jury Replay?" => "Jury Replay beenden?",
        "Recording stops and the recorded footage is lost." => "Die Aufnahme stoppt und die aufgenommenen Bilder gehen verloren.",
        "Keep running" => "Weiterlaufen lassen",
        "Quit" => "Beenden",

        // Notices
        "First start: choose the cameras, then press Done." => "Erster Start: Kameras auswählen, dann auf Fertig klicken.",
        "The settings file couldn't be read, so defaults are used: {}" => {
            "Die Einstellungsdatei konnte nicht gelesen werden, daher gelten die Standardwerte: {}"
        }
        "Inputs come from the command line for this run. Leaving the settings saves them." => {
            "Die Eingänge kommen für diesen Lauf von der Befehlszeile. Beim Schließen der Einstellungen werden sie gespeichert."
        }
        "Jury Replay was restarted after an internal error. Footage from before is lost; the log has the details." => {
            "Jury Replay wurde nach einem internen Fehler neu gestartet. Die Aufnahmen davor sind verloren; Details stehen im Protokoll."
        }
        "Couldn't save the settings: {}" => "Die Einstellungen konnten nicht gespeichert werden: {}",
        "Settings file [keys]: {}" => "Einstellungsdatei [keys]: {}",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `tr("…")` / `trf("…"` text in the app's sources, unescaped.
    fn texts_in(src: &str) -> Vec<String> {
        let mut out = vec![];
        for pat in ["tr(\"", "trf(\""] {
            let mut rest = src;
            while let Some(i) = rest.find(pat) {
                // Skip identifiers that merely end in "tr(" (e.g. "ptr(").
                let before = rest[..i].chars().last();
                rest = &rest[i + pat.len()..];
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let mut s = String::new();
                let mut chars = rest.char_indices();
                while let Some((j, c)) = chars.next() {
                    match c {
                        '\\' => match chars.next().map(|(_, c)| c) {
                            Some('n') => s.push('\n'),
                            Some(c) => s.push(c),
                            None => {}
                        },
                        '"' => {
                            rest = &rest[j + 1..];
                            break;
                        }
                        c => s.push(c),
                    }
                }
                out.push(s);
            }
        }
        out
    }

    #[test]
    fn every_ui_text_has_a_german_translation() {
        let sources = [
            include_str!("jury.rs"),
            include_str!("setup.rs"),
            include_str!("main.rs"),
            include_str!("keys.rs"),
            include_str!("pipeline.rs"),
        ];
        let mut missing = vec![];
        let mut count = 0;
        for src in sources {
            for t in texts_in(src) {
                count += 1;
                if german(&t).is_none() {
                    missing.push(t);
                }
            }
        }
        assert!(count > 100, "found only {count} texts; is the scanner broken?");
        assert!(missing.is_empty(), "no German for: {missing:#?}");
    }

    #[test]
    fn translations_keep_their_placeholders() {
        for src in [include_str!("jury.rs"), include_str!("setup.rs"), include_str!("main.rs"), include_str!("keys.rs"), include_str!("pipeline.rs")] {
            for t in texts_in(src) {
                if let Some(de) = german(&t) {
                    assert_eq!(t.matches("{}").count(), de.matches("{}").count(), "placeholders differ: {t:?} → {de:?}");
                }
            }
        }
    }

    #[test]
    fn fill_and_numbers() {
        assert_eq!(fill("{} s zurück", &[&5]), "5 s zurück");
        assert_eq!(fill("{} von {}", &[&1, &"zwei"]), "1 von zwei");
        assert_eq!(fill("kein Platzhalter", &[&1]), "kein Platzhalter");
        // The *_in variants: the global language is shared by parallel tests.
        assert_eq!(num_in(Lang::De, 1.25, 1), "1,2");
        assert_eq!(num_short_in(Lang::De, 0.25), "0,25");
        assert_eq!(status_in(Lang::De, "1920x1080 UYVY 30.00 fps (measured 29.9)"), "1920x1080 UYVY 30,00 fps (gemessen 29,9)");
        assert_eq!(status_in(Lang::De, "connection lost, retrying"), "Verbindung verloren, neuer Versuch");
        assert_eq!(status_in(Lang::De, "camera not connected"), "Kamera nicht angeschlossen");
        assert_eq!(status_in(Lang::De, "server not reachable"), "Server nicht erreichbar");
        assert_eq!(status_in(Lang::De, "can't decode the video (VP8)"), "Video kann nicht dekodiert werden (VP8)");
        assert_eq!(status_in(Lang::De, "H.264 SRT"), "H.264 SRT");
        assert_eq!(status_in(Lang::De, "waiting for the sender on port 9001"), "warte auf den Sender an Port 9001");
        assert_eq!(status_in(Lang::De, "port 9001 is used by another program"), "Port 9001 wird von einem anderen Programm benutzt");
        assert_eq!(status_in(Lang::De, "wrong user name or password"), "falscher Benutzername oder falsches Passwort");
        assert_eq!(
            status_in(Lang::De, "no access to the camera (allow Jury Replay in System Settings → Privacy & Security → Camera)"),
            "kein Zugriff auf die Kamera (Jury Replay erlauben unter Systemeinstellungen → Datenschutz & Sicherheit → Kamera)"
        );
        assert_eq!(status_in(Lang::De, "1920x1080 MJPG 30.00 fps (measured 30.0)"), "1920x1080 MJPG 30,00 fps (gemessen 30,0)");
        assert_eq!(num_in(Lang::En, 1.25, 1), "1.2");
        assert_eq!(status_in(Lang::En, "connecting"), "connecting");
    }
}
