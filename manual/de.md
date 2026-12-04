# Jury Replay — Bedienungsanleitung

*English version: [en.md](en.md)*

Jury Replay nimmt bis zu vier Kamerabilder auf, aus vMix (über NDI®), von
Kameras am Computer oder aus Netzwerk-Streams (SRT, RTSP, RTMP), und lässt
die Jury einen Versuch noch einmal ansehen: anhalten, zurückspringen,
Zeitlupe, Bild für Bild, eine Kamera vergrößern. Die Aufnahme läuft dabei
immer weiter.

Die Anleitung hat zwei Teile:

- **[Für die Jury](#für-die-jury)**: einen Versuch noch einmal ansehen. Eine Seite.
- **[Für die Betreuung](#für-die-betreuung)**: das Programm vor dem Wettkampf einrichten.

---

## Für die Jury

### Der Bildschirm

![Der Jury-Bildschirm: vier Kameras live, die Zeitleiste und die Knöpfe](images/live-de.jpg)

- **Oben:** die Kameras, alle vier im 2×2-Raster oder eine vergrößert. Sie
  nehmen so viel vom Bildschirm ein wie möglich. Eine vergrößerte Kamera
  wächst aus ihrem Platz im Raster heraus (und kehrt dorthin zurück), so
  sieht man immer, welche es ist. Zeigt die Maus auf eine Kamera, steht
  darauf, was ein Klick bewirkt.
- **Unter den Kameras, links:** **LIVE** (rot), wenn die Kameras das
  aktuelle Geschehen zeigen. **WIEDERHOLUNG −0:07** (gelb), wenn
  zurückgeschaut wird; die Zeit sagt, wie weit hinter Live das Bild ist.
  Daneben: *Angehalten*, *Wiedergabe* oder *Wiedergabe in Zeitlupe*. Bei
  der Wiederholung läuft außerdem ein gelber Rahmen um die Kameras.
  Rechts in dieser Zeile ist das kleine Zahnrad für die Einstellungen.
- **Darunter:** die Zeitleiste über die ganze Breite. Rechts ist *jetzt*,
  links die älteste Aufnahme, die noch da ist (standardmäßig eine Minute).
- **Unten:** fünf große Knöpfe. Die kleine Beschriftung darunter ist die
  zugehörige Taste.

### Die fünf Knöpfe

| Knopf | Taste | Was er tut |
|---|---|---|
| **Live** | Enter | Zurück zum Live-Bild. |
| **5 s zurück** | ← oder J | Hält an und springt 5 Sekunden zurück. Nochmal drücken, um weiter zurückzugehen. |
| **5 s vor** | → | Hält an und springt 5 Sekunden vor. Erreicht der Sprung die Gegenwart, geht es zurück zu Live (mit den Standardeinstellungen). Bei Live ausgegraut (es gibt nichts Späteres). |
| **Pause / Abspielen** | Leertaste | Hält an oder spielt ab der aktuellen Stelle weiter. |
| **Zeitlupe 0,5×** | S | Schaltet die Zeitlupe ein oder aus. Bei Live gedrückt, läuft das Bild ab dem aktuellen Moment in Zeitlupe weiter. Bleibt an, bis sie wieder ausgeschaltet wird. |

Alle Kameras zeigen immer denselben Moment, auch in Zeitlupe und beim
Spulen.

Läuft die Wiedergabe bei den ältesten Aufnahmen (am linken Ende der
Zeitleiste), sind **Zurück**, **Pause** und **Zeitlupe** ausgegraut und tun
nichts: Weiter zurückgehen, anhalten oder verlangsamen würde dort nur dazu
führen, dass das Bild aus der Aufzeichnung fällt. **Live** und **Vor**
gehen weiterhin. Ein angehaltenes Bild behält alle Knöpfe, bis seine
Aufnahmen herausfallen; dann läuft es weiter (oder geht zurück zu Live),
und die Knöpfe wechseln genau in diesem Moment.

![Wiederholung, angehalten 21 Sekunden hinter Live: gelbe Anzeige und gelber Rahmen](images/replay-de.jpg)

### Einen Versuch noch einmal ansehen — der übliche Ablauf

1. **Zurück** drücken (ein- oder zweimal), bis der Versuch beginnt.
2. Bei Bedarf **Zeitlupe**, dann **Abspielen**.
3. Eine Kamera anklicken, um sie groß zu sehen (oder 1–4 drücken). Nochmal
   anklicken oder Esc drücken für alle Kameras.
4. Zum Schluss **Live** drücken.

Holt die Wiedergabe die Gegenwart ein, wechselt sie von selbst zu **Live**.
Das passiert auch, wenn ein Bild so lange angehalten bleibt, dass seine
Aufnahmen aus der Aufzeichnung fallen (mit den Standardeinstellungen nach
etwa einer Minute).

![Eine Kamera vergrößert in der Wiederholung](images/enlarged-de.jpg)

### Weitere Bedienung

| Was | Wie |
|---|---|
| Zu einem beliebigen Moment springen | Auf die Zeitleiste klicken oder darauf ziehen. |
| Ein Bild zurück / vor | , (Komma) und . (Punkt). Hält vorher an. Ist eine Kamera vergrößert, folgen die Schritte deren Bildern. |
| Mit dem Mausrad durchs Video | Das Mausrad irgendwo im Fenster drehen (oder auf dem Trackpad scrollen): nach oben geht es zurück, nach unten vor, ein Bild pro Raste. Zurückdrehen aus Live hält dort an. Funktioniert, solange das Fenster vorne ist. |
| Kamera 1–4 vergrößern | Kamera anklicken oder Tasten 1, 2, 3, 4. |
| Wieder alle Kameras | Vergrößerte Kamera anklicken, oder 0 oder Esc. |

### Was auf einer Kamera stehen kann

| Meldung | Bedeutung |
|---|---|
| **Kein Signal** | Diese Kamera sendet gerade nicht (das letzte Bild bleibt stehen). Die anderen laufen weiter. Sie verbindet sich von selbst wieder. |
| **Keine Aufnahme zu diesem Zeitpunkt** | Diese Kamera hat zu dem angesehenen Zeitpunkt nicht aufgenommen. |
| **Warte auf Bild** | Die Kamera ist gerade erst gestartet. |

### Einstellungen und Beenden

- Das kleine **Zahnrad** (unten rechts, über dem Ende der Zeitleiste) öffnet die
  Einstellungen. Es ist für die Betreuung und kann nach einer PIN fragen.
- Beim Schließen des Fensters kommt zuerst **„Jury Replay beenden?“**, denn
  beim Beenden gehen die Aufnahmen verloren. **Weiterlaufen lassen** ist die
  sichere Antwort.

---

## Für die Betreuung

### Installieren

Den Installer für Ihr System von der **Releases**-Seite des Projekts auf
GitHub (github.com/lars250698/jury-replay/releases) laden und installieren.
NDI ist bei Jury Replay dabei; sonst muss nichts installiert werden.

- **macOS:** die `.dmg` öffnen und *Jury Replay* in *Programme* ziehen.
  Beim ersten Mal mit Rechtsklick → **Öffnen** → **Öffnen** starten (macOS
  fragt einmal, weil das Programm nicht aus dem App Store kommt). In der
  `.dmg` liegt auch die Lizenzvereinbarung.
- **Windows:** `Jury-Replay-…-windows-x64-setup.exe` ausführen. Meldet Windows
  „Der Computer wurde durch Windows geschützt“, auf **Weitere
  Informationen** → **Trotzdem ausführen** klicken (einmalig). Der
  Installer zeigt die Lizenzvereinbarung, installiert dann für den
  aktuellen Benutzer und legt einen Startmenü-Eintrag an.

### Aktualisieren

Startet Jury Replay mit Internetverbindung, sucht es nach einer neueren
Version. Gibt es eine, erscheint ein kleiner **blauer Punkt** am Zahnrad,
und oben in den Einstellungen steht *„Jury Replay … ist verfügbar.“*

1. Auf **Update installieren…** klicken, dann auf **Installieren und neu
   starten**.
2. Jury Replay lädt das Update, installiert es und startet neu (unter
   Windows erscheint kurz ein Fortschrittsfenster). Die Einstellungen
   bleiben erhalten.

Die Installation startet das Programm neu, daher **gehen die Aufnahmen
verloren**: zu Hause oder vor dem Wettkampf aktualisieren, nie währenddessen.
Ohne den Knopf wird nichts installiert. Ohne Internet (in der Halle normal)
passiert nichts; das Programm läuft wie bisher. **Jetzt prüfen** unter
*Diagnose* sucht erneut.

### Starten

Jury Replay auf dem Computer starten, der den Jury-Bildschirm zeigt. Es
öffnet sich im Vollbild. Beim allerersten Start öffnen sich die
Einstellungen von selbst: Kameras auswählen, dann auf **Fertig** klicken.

Solange Jury Replay läuft, bleibt der Bildschirm an und der Computer geht
nicht in den Ruhezustand.

Sollte Jury Replay wegen eines internen Fehlers einmal beendet werden,
startet es sich innerhalb weniger Sekunden selbst neu. Bleibt der
Bildschirm länger als eine Minute stehen, wird es ebenso neu gestartet.
Die Aufnahmen davor
sind dann verloren; die Einstellungen zeigen einen Hinweis, Details stehen
im Protokoll.

### Einstellungen öffnen

Unten rechts im Jury-Bildschirm auf das **Zahnrad** klicken (über dem Ende
der Zeitleiste). Ist eine PIN gesetzt, diese
eingeben und auf **Öffnen** klicken (oder Enter). Nach einer falschen PIN
gibt es nur eine kurze Pause, dann geht es weiter.

Die Einstellungen öffnen sich rechts; die Jury-Ansicht links lässt sich
weiter mit der Maus bedienen. Tasten und Jog-Rad tun nichts, solange die
Einstellungen offen sind, und die Wiedergabe kehrt nicht von selbst zu LIVE
zurück. Darum die Einstellungen schließen, wenn Sie fertig sind.
Änderungen werden mit **Fertig** gespeichert.

![Die Einstellungen rechts, die Jury-Ansicht links bleibt bedienbar](images/settings-de.jpg)

### Eingänge

Oben: wie viele NDI-Quellen und IP-Kameras im Netzwerk sind, wie viele
Kameras an diesem Computer angeschlossen sind, und der Markenhinweis von NDI
mit einem Link zu ndi.video.

Ein Block pro Kameraplatz (1–4):

- **Aktiv:** ob der Platz benutzt wird.
- **Quelle:** eine Kamera an diesem Computer (Webcam oder Capture-Gerät,
  unter *Kameras an diesem Computer*), eine NDI-Quelle aus dem Netzwerk
  (unter *NDI-Quellen*), eine im Netzwerk gefundene IP-Kamera (unter
  *IP-Kameras (ONVIF)*), *Netzwerk-Stream (RTSP, SRT, RTMP)*,
  *SRT-Sender (Handy, Encoder) sendet an diesen Computer*, *Testkamera
  (erzeugt)* zum Ausprobieren ohne vMix, oder *Keine*. Die Listen
  aktualisieren sich selbst.
  Eine gespeicherte Quelle, die gerade fehlt, ist mit *(nicht im Netzwerk)*
  oder *(nicht angeschlossen)* markiert; Jury Replay verbindet sich, sobald
  sie wieder da ist. Eine Kamera an diesem Computer kann nur einen Platz
  versorgen.
- **Adresse** (nur bei *Netzwerk-Stream*): wo Jury Replay den Stream
  abholt. Jury Replay verbindet sich immer selbst; die Gegenseite wartet:
  - **SRT aus vMix:** in vMix beim Ausgang den SRT-Typ **Listener** mit
    einem Port (z. B. 9000) einstellen. Eintragen: `srt://`, Name oder
    IP-Adresse des vMix-Computers und der Port: `srt://vmix-pc:9000`.
  - **RTSP** (IP-Kameras): die Stream-Adresse der Kamera, z. B.
    `rtsp://192.168.1.20/stream1`. Mit Passwort:
    `rtsp://benutzer:passwort@192.168.1.20/stream1`. Das Protokoll
    verbirgt das Passwort, aber die Einstellungsdatei speichert die Adresse
    im Klartext, wie die Einstellungs-PIN: dafür eine eigene
    Kamera-Anmeldung nehmen, keine wichtige.
  - **RTMP:** die Adresse auf dem RTMP-Server, zu dem vMix oder die Kamera
    sendet, z. B. `rtmp://server/live/front`.

  Stream-Bilder kommen etwas später an als über NDI (bei SRT etwa eine
  Viertelsekunde, bei RTMP mehr). Hinkt eine solche Kamera den anderen
  hinterher, bei den anderen den *Versatz* erhöhen.
- **IP-Kameras (ONVIF):** Die meisten IP- und PTZ-Kameras melden sich im
  Netzwerk und erscheinen von selbst in der Liste. Nach der Auswahl
  **Benutzername** und **Passwort** eintragen (die Anmeldung der Webseite
  der Kamera) und auf **Verbinden** klicken. Jury Replay fragt die Kamera
  nach ihrem Videostream (1080p, wenn vorhanden) und trägt die Adresse ein;
  danach ist der Platz ein *Netzwerk-Stream*. Eine Kamera, die nicht in der
  Liste steht (manche lassen sich so nicht finden): ihre RTSP-Adresse als
  *Netzwerk-Stream* eintragen.
- **SRT-Sender sendet an diesen Computer:** für Handys und Encoder, die an
  eine Adresse senden (z. B. die kostenlose App *Larix Broadcaster*, OBS,
  viele Encoder und Action-Kameras). Jury Replay wartet am **Port** des
  Platzes (9001 für Platz 1, 9002 für Platz 2 …); die Einstellungen zeigen
  die Adressen, die im Sender einzutragen sind, z. B.
  `srt://192.168.1.10:9001`. Jeder Platz braucht seinen eigenen Port. Handy
  und dieser Computer müssen im selben Netzwerk sein.
- **Netzwerkzugriff:** Wenn Jury Replay zum ersten Mal nach IP-Kameras
  sucht oder auf einen Sender wartet, fragt das System eventuell, ob es das
  Netzwerk benutzen darf. Mit **Erlauben** antworten (macOS: *Erlauben* für
  das lokale Netzwerk; Windows: für *private Netzwerke* erlauben, dafür
  braucht es eventuell einen Administrator). Wird die Frage unter Windows
  geschlossen oder abgebrochen, sperrt Windows Jury Replay: Ein Platz wartet
  dann weiter auf seinen Sender, und es werden keine IP-Kameras gefunden.
  Nachträglich erlauben unter *Windows-Sicherheit → Firewall- &
  Netzwerkschutz → Zugriff von App durch Firewall zulassen* (**Jury Replay**
  für *Privat* ankreuzen).
- **Kamerazugriff:** Wenn eine Kamera an diesem Computer zum ersten Mal
  benutzt wird, fragt das System eventuell, ob Jury Replay die Kamera
  benutzen darf. Mit **Erlauben** (auf macOS: **OK**) antworten. Wurde der
  Zugriff verweigert, sagt die Zeile des Platzes das und wo man ihn erlaubt
  (macOS: *Systemeinstellungen → Datenschutz & Sicherheit → Kamera*;
  Windows: *Einstellungen → Datenschutz und Sicherheit → Kamera*, „Desktop-Apps
  Zugriff auf Ihre Kamera gewähren“).
- **Bezeichnung:** der Name auf dem Kamerabild (zum Beispiel „Front“,
  „Seite links“).
- **Versatz:** zeigt diese Kamera um die eingestellte Zeit später
  (0–5000 ms), live und in der Wiederholung, damit alle Kameras denselben
  Moment zeigen. Nur nötig, wenn eine Kamera den anderen sichtbar
  vorausläuft. Wirkt sofort, ohne die Aufnahme neu zu starten.
- Die grüne Zeile darunter zeigt, was der Platz gerade aufnimmt.

Geänderte Quellen (und Puffer-Einstellungen, siehe unten) gelten erst,
wenn sie übernommen werden. **Übernehmen
startet die Aufnahme neu und leert den Puffer** — also vor dem Durchgang
erledigen, nicht während eines Versuchs. Solange solche Änderungen
ausstehen, bietet eine Leiste unten in den Einstellungen **Jetzt
übernehmen** oder **Änderungen verwerfen** an; bei **Fertig** wird noch
einmal gefragt.

### Puffer

- **Pufferlänge:** wie weit die Jury zurückgehen kann (10 bis 600 s,
  Standard 60 s).
- **JPEG-Qualität:** Bildqualität der Aufnahme (50–95). 85 ist der
  getestete Standardwert; höher braucht mehr Speicher.
- **Speicherbedarf (geschätzt):** wie viel Arbeitsspeicher der Puffer
  braucht, pro Kamera und insgesamt, verglichen mit dem Speicher dieses
  Computers. Der Puffer jeder Kamera ist auf das begrenzt, was der Computer
  übrig hat. Rot heißt: Diese Grenze ist erreicht, der Puffer hält weniger
  als die eingestellte Länge. Dann einen kürzeren Puffer oder eine
  geringere Qualität wählen.

Auch diese Änderungen starten beim Übernehmen die Aufnahme neu.

### Bedienung

- **Sprung zurück / vor:** wie viele Sekunden **Zurück** und **Vor**
  springen (1–30 s, Standard 5 s).
- **Zeitlupen-Tempo:** 0,25×, 0,5× oder 0,75×.
- **Am Live-Ende:** zu Live wechseln, wenn die Wiedergabe aufholt
  (standardmäßig an).
- **Bei den ältesten Aufnahmen:** zu Live wechseln, wenn ein Bild so lange
  angehalten (oder in Zeitlupe) bleibt, dass es aus dem Puffer fällt
  (standardmäßig an). Ist es aus, läuft die Wiedergabe in normalem Tempo
  ab den ältesten verbliebenen Aufnahmen weiter.
- **Ohne Bedienung:** nach einer Zeit ohne Eingabe zu Live wechseln
  (standardmäßig aus).
- **Tasten:** eine Taste anklicken, um sie zu entfernen; auf **Taste
  hinzufügen** klicken und die neue Taste drücken, um eine hinzuzufügen.
  Eine Taste kann nur eine Sache auslösen; war sie schon vergeben, steht
  dort, was sich geändert hat. **Alle Tasten zurücksetzen** stellt die
  Tabelle aus dem Jury-Teil oben wieder her. Maus und Bildschirmknöpfe
  funktionieren immer.

Diese Einstellungen wirken sofort, ohne die Aufnahme neu zu starten.

### Anzeige

- **Sprache:** *Automatisch* (folgt der Systemsprache: Deutsch auf einem
  deutschen System, sonst Englisch), *English* oder *Deutsch*. Wirkt sofort.
- **Vollbild:** wirkt sofort.
- **Monitor:** auf welchem Bildschirm das Programm beim nächsten Start
  aufgeht (0 = wo das Fenster aufgeht; 1, 2 … in der Reihenfolge des
  Systems).
- **PIN für Einstellungen:** leer lassen für keine PIN. Sie hält Neugierige
  von den Einstellungen fern; ein Sicherheitsmerkmal ist sie nicht.

### Diagnose

Zum Prüfen und zur Fehlersuche: NDI-Version, Speicher- und CPU-Last,
Bildschirmrate, wo Einstellungsdatei und Protokolldatei liegen, und pro
Kamera Bildrate, verworfene Bilder, Pufferfüllung, Signalverluste und
Neustarts. *Ausgedünnt* zählt Bilder, die mit Absicht ausgelassen werden,
weil die Kamera schneller sendet, als die App aufnimmt (60 Bilder pro
Sekunde); das ist kein Fehler. **Protokollordner zeigen** öffnet den Ordner mit den
Protokolldateien. *Updates* zeigt, ob eine neuere Version verfügbar ist
(siehe *Aktualisieren*).

### Wenn etwas nicht stimmt

| Problem | Was tun |
|---|---|
| Eine Kamera zeigt **Kein Signal** | Prüfen, ob vMix diesen Ausgang über NDI sendet, und das Netzwerkkabel prüfen. Jury Replay verbindet sich von selbst wieder, sobald das Signal zurück ist. |
| Eine Quelle ist *(nicht im Netzwerk)* | Wie oben. Der Name muss zu dem passen, was vMix sendet. |
| Eine Kamera an diesem Computer ist *(nicht angeschlossen)* oder zeigt **Kein Signal (Kamera nicht angeschlossen)** | USB- oder HDMI-Kabel prüfen und ob die Kamera eingeschaltet ist. Jury Replay startet sie von selbst wieder, sobald sie zurück ist. |
| **Kein Signal (kein Zugriff auf die Kamera …)** | Das System lässt Jury Replay die Kamera nicht benutzen. Dort erlauben, wo die Meldung es sagt, dann Jury Replay neu starten. |
| **Kein Signal (Kamera wird von einem anderen Programm benutzt)** | Das andere Programm schließen (Videoanrufe, Kamera-App, OBS …). Jury Replay versucht es jede Sekunde neu. |
| **Kein Signal (Server nicht erreichbar)** oder **(keine Antwort vom Server)** | Stream-Adresse und Netzwerkkabel prüfen, und ob die Gegenseite sendet. Bei SRT: der SRT-Ausgang in vMix muss auf *Listener* mit diesem Port stehen. Jury Replay versucht es alle 2 Sekunden neu. |
| **Kein Signal (keine Verbindung …)** | Genaueres erfährt Jury Replay nicht. Computer- oder Servernamen prüfen, den Teil danach (z. B. `/live/front`), eine SRT-Passphrase, falls gesetzt, und ob die Gegenseite sendet. Bei SRT aus vMix: Ausgang auf *Listener* mit diesem Port. |
| **Kein Signal (Stream auf dem Server nicht gefunden)** | Der Teil nach dem Servernamen (z. B. `/live/front`) passt nicht zu dem, was gesendet wird. |
| **Kein Signal (der Server verlangt Benutzername und Passwort)** | In die Adresse schreiben: `rtsp://benutzer:passwort@kamera/stream1`. |
| **Kein Signal (Stream beendet)** | Der Sender hat aufgehört. Jury Replay verbindet sich wieder, sobald er wieder sendet. |
| **Kein Signal (warte auf den Sender an Port …)** | Es hat sich noch niemand verbunden. Die Adresse im Sender prüfen (die Einstellungen zeigen sie) und ob Handy oder Encoder im selben Netzwerk sind und senden. Unter Windows Jury Replay in der Firewall erlauben (siehe *Netzwerkzugriff*). |
| **Kein Signal (Port … wird von einem anderen Programm benutzt)** | Ein anderes Programm oder ein anderer Platz wartet an diesem Port. Einen anderen **Port** wählen. |
| Eine IP-Kamera steht nicht in der Liste | Sie bietet eventuell kein ONVIF, oder ONVIF ist auf ihrer Webseite ausgeschaltet. Ihre RTSP-Adresse als *Netzwerk-Stream* eintragen (steht in der Anleitung der Kamera). Unter Windows prüfen, ob Jury Replay in der Firewall erlaubt ist (siehe *Netzwerkzugriff*). |
| **falscher Benutzername oder falsches Passwort** nach *Verbinden* | Die Anmeldung der Webseite der Kamera verwenden. Bei manchen Kameras müssen ONVIF-Benutzer auf der Webseite eigens angelegt werden. |
| Eine Kamera läuft den anderen etwas voraus | Eingänge → **Versatz** bei dieser Kamera erhöhen, bis sie zu den anderen passt. |
| Der Puffer enthält weniger als seine Länge | Diagnose zeigt „enthält X von Y s“. Direkt nach dem Start füllt er sich noch. Sonst vergrößert er sich von selbst. |
| Der Jury-Bildschirm meldet **NDI konnte nicht geladen werden** | Ein Teil der Installation fehlt. Jury Replay neu installieren (siehe *Installieren*), dann neu starten. |
| Etwas anderes | Diagnose → **Protokollordner zeigen** und die neueste Protokolldatei schicken. Darin steht jeder Signalverlust, jede Formatänderung und jeder Fehler mit Uhrzeit. Das Protokoll ist auf Englisch. |

### Wo was liegt

| Was | macOS | Windows |
|---|---|---|
| Einstellungen | `~/Library/Application Support/jury-replay/config.toml` | `%APPDATA%\jury-replay\config.toml` |
| Protokolle (die letzten 20 Starts) | `…/jury-replay/logs/` | `…\jury-replay\logs\` |

Die Aufnahme selbst liegt nur im Arbeitsspeicher; auf die Festplatte wird
nichts geschrieben.

---

NDI® ist eine eingetragene Marke der Vizrt NDI AB. Jury Replay enthält die
NDI-Laufzeit; mehr über NDI unter [ndi.video](https://ndi.video). Jury Replay
ist freie Software unter der MIT-Lizenz. Die Lizenzen der übrigen Software
darin stehen in `THIRD-PARTY-NOTICES.txt`: unter Windows neben dem
Programm, unter macOS im App-Paket (Rechtsklick auf die App → Paketinhalt
zeigen → Contents → Resources).
