# Sounds

`transcribed-<language>.flac` says "This call is being transcribed." in each
language of the app. Both people in a call hear it when what they say begins to
be turned into text (`src/call_view/sign.rs`).

The voices are synthetic and free to ship. English, Spanish, French, Chinese and
Hindi come from Kokoro-82M (Apache-2.0), Norwegian from the Piper voice
`no_NO-talesyntese-medium`, whose recordings are in the public domain (CC0).
Each was checked with a speech recognizer, which wrote the sentence down word
for word. The ring tone is made by the app itself.
