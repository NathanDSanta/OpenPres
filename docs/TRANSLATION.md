# Translation

Phones listen to a live translation of the service with the **OpenPres Translation** app
(repo `OpenPres-T`). Each translation **channel** (a track) has a name phones show and,
optionally, a language; there can be up to 16 (two interpreters into Spanish, one into English…).

## Modes

| Mode | Where the sound comes from | Text | Status |
|---|---|---|---|
| **Interpreter** (`manual`) | An interpreter speaks into a microphone plugged into the server's computer. That input goes to a bus, like any other input, and phones hear that bus. | None | Works |
| **Interpreter + text** (`hybrid`) | The same. | What the interpreter says, written as they speak (speech recognition): phones read it, screens and the stream show it in a Live text element. | Works |
| **Automatic** (`automatic`) | The computer translates another bus (the preacher's microphone) by itself. | | Not available yet |

## Setting up an interpreter's channel

1. **Audio page:** give the interpreter's microphone its own bus (e.g. bus 9, named
   "Interpreter"), with that computer input as the bus's input. It doesn't need an output: it
   only goes to the phones. The bus fader sets the phones' volume, and muting the bus mutes them.
2. **Translation page:** a channel in Spanish, mode Interpreter (or Interpreter + text), that bus,
   on.
3. **Server & security:** remote access must be on, or phones can't reach the server.
4. **Phones:** on the same Wi-Fi as the server, open the Translation app. It finds the server
   by itself (or takes a typed address), lists the channels that are on, and keeps playing with
   the screen off.

The Translation page shows how many phones are listening, and why phones hear nothing when a
channel is on but has no bus, or is set to automatic.

## Live text (Interpreter + text)

The server writes what is said on the interpreter's bus with **Soniox** real-time speech
recognition (`live_text/`), in the cloud: the phones only receive text.

- **The key:** the church's own Soniox API key (soniox.com, Console), in **Settings** (admin
  only). The church pays Soniox directly, about $0.12 per hour per channel. Without a key the
  channel plays its sound and says the text needs a key.
- **One language:** the session is restricted to the channel's language, so the preacher heard
  through the interpreter's microphone doesn't end up in the text.
- **Vocabulary:** every session sends the books of the Bible, names general engines get wrong
  and church words in the channel's language (built in for Spanish, English and Romanian,
  `live_text/vocabulary.rs`), and the church's own words from the Translation page (pastors'
  names, the church's, places). No training is needed; a word that keeps coming out wrong is
  added there.
- **How it runs:** a session per channel while it's on and the server is active. It joins the
  bus's shared feed at 16 kHz mono (`audio::listen`), so it costs the computer next to nothing;
  sessions are renewed before Soniox's 300-minute limit, and after a problem (no internet, a
  refused key) it tries again, waiting up to a minute. The Translation page shows the problem.
- **Lines:** a line ends when the interpreter pauses (or at the end of a long sentence). Each
  channel keeps its last 50 lines while the server runs; nothing is saved.

## Captions on YouTube

A channel's live text can go to YouTube as closed captions while the stream is sent
(`live_text/youtube.rs`). YouTube takes one caption track per stream, over HTTP POST.

1. **YouTube Studio:** the stream's Settings, Closed captions on, "HTTP POST"; copy the captions
   ingestion URL. A broadcast delay of 30 or 60 seconds (Advanced) lines the captions up.
2. **Stream page:** paste the URL and choose the channel (stream settings `captions_url`,
   `captions_track`; the URL holds the stream key, so managers see it masked).
3. While the stream is sent, each finished line goes as a `text/plain` POST to the URL with
   `&seq=1`, `&seq=2`…: a timestamp line (UTC, `2026-12-06T11:02:13.250`) then the text, long
   lines cut into pieces of up to 84 characters timed across the line. YouTube refuses
   timestamps more than about a minute off, so the computer's clock must be right.
   `GET /api/stream/status` says how many were sent (`captions.sent`) or the problem.

## For phones (no login)

While remote access is on, anyone on the network can do these things, and nothing else:

- `GET /api/translation/tracks` →
  `{"tracks": [{"id": "es", "language": "es", "lang": "es", "name": "Español", "live": true, "captions": true}]}`.
  `id` is the key to listen with (`language` repeats it, for apps that listened by language);
  `captions` says the channel has live text.
- `GET /api/translation/tracks/es/listen` → the channel's sound while it's on: raw 16-bit PCM,
  little-endian, 24 kHz mono by default (`?rate=48000|24000|16000&mono=0|1`), in chunks of
  50 ms. Answers 409 when the channel is off (or set to automatic), and 409 while the server
  sleeps. A phone that's listening is cut off when its channel goes off or moves to another bus;
  it reconnects and finds out.
- `GET /api/translation/tracks/es/text` → the channel's live text, one line of JSON per change
  (`application/x-ndjson`), and an empty line every 10 seconds of silence:

  ```json
  {"track": "es", "done": 12, "lines": ["…", "…"], "text": "Porque de tal manera", "partial": " amó Dios", "at": 1764863000000}
  ```

  `lines` are the last finished lines, the last of them being line number `done`; the first
  message carries the last 20, the others the last 5, so a phone keeps the lines it has and adds
  those numbered past them. `text` is the line in progress (final words) and `partial` its
  newest words, which may still change. Answers 409 for a channel without live text; a phone is
  cut off when its channel stops having it.

Every phone on a channel shares one feed on the server (`audio/listen.rs`), so many phones cost
about what one does.

## For the manager

`GET /api/translation` and `PUT /api/translation` (operators, any mode):

```json
{
  "languages": [{ "code": "es", "name": "Español", "english": "Spanish" }],
  "tracks": [{
    "id": "es", "name": "Español", "language": "es", "on": true, "mode": "hybrid", "bus": 9,
    "source_bus": 1, "live": true, "problem": null, "listeners": 4, "captions": true,
    "text": { "running": true, "problem": null }
  }],
  "words": ["Pastor Ionescu"],
  "speech_key_set": true,
  "reachable": true
}
```

`PUT` takes `{"tracks": [...], "words": [...]}` with the settings fields (`id`, `name`,
`language`, `on`, `mode`, `bus`, `source_bus`) and answers like `GET`; without `words` the words
stay as they are. Both buses are kept, so switching modes keeps both choices. `listeners`
counts phones only. The settings are in `translation.json` in the server's data folder; the key
is `speech_key` in the general settings (`PUT /api/config`, admin; `GET` shows it masked).

Live text for screens:

- `GET /api/translation/text` → `{"texts": [Snapshot…]}`, every channel with live text now.
- `GET /api/translation/text/events` → server-sent events (`text`), a Snapshot per change, for
  managers in a browser. The server's own windows get the same as `openpres://live-text` events.

## What the automatic mode will add

The design leaves room for it without changing the phones' side:

- **Listening to the source:** the engine joins the source bus's feed at 16 kHz mono, as the
  live text does, and asks Soniox for one-way translation into the channel's language (one
  stream returns the transcript and the translation).
- **A voice:** a synthesized voice plays into a bus, and `Track::sound` returns that bus, so
  phones hear it exactly like an interpreter.
- **Text:** the translation goes to the same live text, so phones and screens need no change.
- **More languages:** a line in `translation::LANGUAGES`.
