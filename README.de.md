# Download Smithy

**Videolink einfügen, Qualität wählen, herunterladen.** Für macOS, Windows und Linux, auf Deutsch und Englisch.

[English](README.md) · Deutsch

![Download Smithy](assets/screenshot.webp)

## Was die App kann

- Lädt von allen Seiten, die [yt-dlp](https://github.com/yt-dlp/yt-dlp) unterstützt. yt-dlp, ffmpeg und deno sind enthalten.
- Videos bis zur besten Qualität oder nur den Ton, auf Wunsch in einem bestimmten Codec.
- Musik mit Cover und Angaben, nach Interpret und Album sortiert.
- Mehrere Links auf einmal, Playlists oder nur einen Ausschnitt eines Videos.
- Folgt Kanälen und zeigt oder lädt neue Videos: alle oder nur solche, die zu eigenen Regeln passen.
- Ein Ordner pro Kanal, Downloads nur nachts und ein durchsuchbarer Verlauf.

## Download

Die Datei für das eigene System steht unter [Neueste Version](https://github.com/JustSomeInu/download-smithy/releases/latest). Alles Nötige ist enthalten.

| System | Datei |
| --- | --- |
| macOS (Apple-Chip) | `Download-Smithy_<Version>_aarch64.dmg` |
| Windows (64 Bit) | `Download-Smithy_<Version>_x64-setup.exe` |
| Linux (64 Bit) | `Download-Smithy_<Version>_amd64.AppImage` |

Der [Smithy Hub](https://github.com/JustSomeInu/smithy-hub/releases/latest) installiert und aktualisiert alle Smithy-Apps an einem Ort.

Zum Prüfen eines Downloads `SHA256SUMS.txt` von derselben Seite daneben legen und
`sha256sum -c --ignore-missing SHA256SUMS.txt` ausführen (macOS: `shasum -a 256 -c --ignore-missing SHA256SUMS.txt`).
Unter Windows das Ergebnis von `Get-FileHash <Datei>` in PowerShell mit der Liste vergleichen.

### Erster Start

Die Apps sind nicht mit einem bezahlten Zertifikat signiert, deshalb warnen macOS und Windows einmal.

- **macOS:** Die App öffnen und die Warnung schließen. Dann unter **Systemeinstellungen → Datenschutz & Sicherheit**
  bis zum Hinweis auf Download Smithy blättern und **Dennoch öffnen** wählen.
- **Windows:** Erscheint SmartScreen, **Weitere Informationen** und dann **Trotzdem ausführen** wählen.
- **Linux:** Die `.AppImage` ausführbar machen (Dateieigenschaften oder `chmod +x`) und starten.

### Aktualisieren

Die neue Version über die alte installieren: die neue `-setup.exe` ausführen, die App in den Programmen ersetzen oder
die `.AppImage` austauschen. Einstellungen bleiben erhalten.

## So geht es

1. Einen oder mehrere Links einfügen. Eine Vorschau zeigt, was dahinter steckt.
2. Eine Qualität wählen oder **Nur Ton**.
3. Der Zielordner lässt sich mit einem Klick ändern. **Ein Ordner pro Kanal** sortiert die Downloads.
4. **In die Warteschlange** drücken.

Verlangt eine Seite eine Anmeldung oder Altersprüfung, unter **Browser-Cookies** den Browser wählen, in dem
die Anmeldung besteht. Funktionieren Downloads nicht mehr, hilft oft **Aktualisieren** oben rechts: Seiten
ändern sich häufig, und yt-dlp muss dann nachziehen.

Bitte nur herunterladen, was erlaubt ist.

## Einstellungen erklärt

**Einfach** reicht für die meisten Downloads. **Erweitert** bringt den Rest; nichts davon ist nötig, und in
Einfach hat es keine Wirkung. Die Auswahl wird gemerkt.

### Quelle und Qualität

| Einstellung | Bedeutung |
| --- | --- |
| Kopierte Links anbieten | Liegt beim Zurückkehren ins Fenster ein Videolink in der Zwischenablage, übernimmt ihn ein Klick. Anfangs aus. Die Zwischenablage wird nicht gespeichert. |
| Nur einen Ausschnitt laden | Speichert nur ein Kapitel oder die Zeit zwischen **Anfang** und **Ende**. Erscheint bei einzelnen Videos. |
| Genaue Schnitte | Ein Ausschnitt beginnt sonst bis zu einige Sekunden früher, nämlich dort, wo sich ohne Umwandeln schneiden lässt. Hiermit stimmt die Zeit genau, es dauert aber länger. |
| Qualität | **Beste** nimmt die höchste Auflösung der Seite. **1080p**, **720p** und **480p** sind Obergrenzen und ergeben kleinere Dateien. **Nur Ton** speichert den Ton, **Musik** sortiert Lieder nach Interpret und Album. |
| Videocodec | Das Format des Bildes. **Automatisch** nimmt die beste Fassung der Seite. **H.264** läuft überall, **H.265** und **VP9** sind kleiner, **AV1** ist am kleinsten und braucht ein neues Gerät. |
| Audioformat | Für Nur Ton und Musik. **MP3** läuft überall, **M4A** und **Opus** klingen bei gleicher Größe besser, **FLAC** ist groß, **Original** wird nicht umgewandelt. |
| Zielordner | Hier landen die Dateien. Ein Klick auf den Pfad ändert ihn. |
| Ein Ordner pro Kanal | Sortiert Downloads in einen Ordner mit dem Namen des Kanals. |
| Browser-Cookies | Nutzt die Anmeldung des gewählten Browsers, für private, nur für Mitglieder sichtbare oder altersbeschränkte Videos. Anfangs **Keine**. Unter Windows den Browser vorher schließen. |

### Erweitert

| Einstellung | Bedeutung |
| --- | --- |
| Container | Die Art der Videodatei. **mp4** (anfangs) läuft fast überall, **mkv** nimmt alles auf, **webm** ist für Webseiten gedacht. |
| Ton in Videos | Das Audioformat in Videos. **Automatisch** behält, was die Seite liefert. |
| Format-ID | Wählt statt der Qualität oben genau eine Fassung aus der Liste der Seite. |
| Metadaten, Vorschaubild, Kapitel, Untertitel einbetten | Schreibt Titel und Kanal, das Vorschaubild, Kapitelmarken oder Untertitel in die Datei. Anfangs alles aus. |
| Sprachen der Untertitel | Sprachkürzel mit Komma, etwa `en.*,de`. |
| SponsorBlock | Schneidet Stellen aus YouTube-Videos, die andere Zuschauer markiert haben: **Sponsor**, **Eigenwerbung**, **Intro**, **Outro** oder **Aufrufe zum Abonnieren**. |
| Umfang | Was bei einem Videolink aus einer Playlist geladen wird: nur das **einzelne Video** oder die ganze **Playlist**. |
| Playlist-Einträge | Welche Einträge geladen werden, etwa `1-5,8`. Leer heißt alle. |
| Dateinamen, Vorlage für Dateinamen | Ein fertiges Muster für die Namen oder ein eigenes in der Schreibweise von yt-dlp. |
| Browser-Profil, cookies.txt-Datei | Für Browser mit mehreren Profilen oder für Cookies aus einer Datei. |
| YouTube-Client | Auf **Automatisch** lassen, solange YouTube-Downloads funktionieren. |
| Tempolimit | Zum Beispiel `2M` für 2 MB pro Sekunde. Leer heißt kein Limit. Ausschnitte werden nicht gebremst. |
| Proxy | Leitet Downloads über einen anderen Server, etwa `http://host:8080`. |
| Weitere yt-dlp-Optionen | Für alle, die yt-dlp kennen. Optionen, die andere Programme starten würden, sind gesperrt. |
| Befehl | Zeigt den genauen yt-dlp-Befehl, der ausgeführt wird. |

### Warteschlange

| Einstellung | Bedeutung |
| --- | --- |
| Nachts laden | Downloads beginnen nur zwischen zwei Uhrzeiten, etwa 01:00 und 06:00. Die App muss offen und der Computer wach bleiben. **Jetzt starten** macht eine Ausnahme. |
| Wenn fertig (Erweitert) | Einen Ton abspielen, den Ordner öffnen oder den Computer in den Ruhezustand versetzen. |

### Abos

| Einstellung | Bedeutung |
| --- | --- |
| Qualität, Videocodec, Ordner | Für jedes Abo einzeln. |
| Neue Videos automatisch laden | Ohne diese Wahl werden neue Videos nur aufgelistet. |
| Regeln: nur bestimmte Videos | Unter **Bearbeiten**: Wörter, die im Titel vorkommen oder fehlen müssen, kürzeste und größte Länge sowie **Shorts auslassen**. |
| Speicherlimit | Unter **Bearbeiten**, in GB. Ist ein neues Video des Abos fertig, kommen die ältesten in den Papierkorb, bis der Rest passt. Anfangs aus. Das neueste bleibt immer, und von Hand unter „Download“ geladene Videos werden nie angetastet. |
| Beim Start der App prüfen | Sucht bei jedem Start nach neuen Videos. Anfangs aus; **Alle prüfen** geht jederzeit. |
| Sichern, Wiederherstellen | Speichert die Abos in eine Datei und fügt sie wieder hinzu. |

**Neue Versionen melden** ganz unten im Fenster ist anfangs an.

## Gut zu wissen

- **Codec:** Gibt es das Video im gewählten Codec, wird es unverändert geladen. Sonst wird es danach umgewandelt, was länger dauert.
- **Musik:** Gespeichert wird als `Interpret/Album/01 - Titel`, mit Cover und Angaben in der Datei. Der Link eines Albums lädt alle Lieder.
- **Ordner pro Kanal:** Videos ohne Kanal kommen nach „Other“. Schon vorhandene Dateien werden nicht verschoben.
- **Abos sichern:** Ordner, Cookies, Proxy, Tempolimit und weitere Optionen stehen nicht in der Datei.
- **Wenn eine Seite nicht mehr geht:** **Aktualisieren & wiederholen** holt ein neueres yt-dlp und versucht es noch einmal.
- **Ruhezustand:** Er beginnt nach 30 Sekunden, die sich abbrechen lassen, und nicht nach einem fehlgeschlagenen Download.
- **Senden an:** Fertige Dateien lassen sich an Cut, Shrink oder Audio Smithy weitergeben, wenn diese installiert sind und schon einmal geöffnet wurden.

## Datenschutz

Die App spricht nur mit den Seiten der eingefügten Links und mit GitHub, wenn yt-dlp aktualisiert wird. Ist
SponsorBlock an, wird auch dessen Server gefragt. Einmal pro Start fragt die App GitHub nach einer neuen
Version. Das lässt sich abschalten, und nichts wird von selbst installiert. Einstellungen, Verlauf und Abos bleiben auf dem
Computer. **Fehlerbericht kopieren** legt einen kurzen Text ohne persönliche Ordner und Passwörter in die Zwischenablage.
Von selbst wird nichts gesendet.

## Lizenz

Copyright © 2026 JustSomeInu. Freie Software unter der [GNU General Public License](LICENSE), Version 3 oder neuer,
ohne jede Gewährleistung. Hinweise für Entwickler und zu enthaltenen Teilen anderer stehen in der [englischen Fassung](README.md).
