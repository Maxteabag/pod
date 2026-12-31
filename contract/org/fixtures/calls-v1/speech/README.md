# What the simulated callers say

Nineteen lines in English and twelve in Norwegian, all in synthetic voices. The simulated callers of
the [call sandbox](../../../../../org-rs/scribe/sim) say them to each other, and the tests of the
transcriber listen to them.

- `alice-01.flac` and the others are one line each: one voice, 16 kHz, 16 bits.
- `speech.json` says of each line who says it in which language, its words, its length and its
  SHA-256. `turns` is a conversation of twelve of them with the time at which each begins. Two begin
  while the line before is still being said. `turns_norwegian` is another one.
- Every line has a word that is in no other, like "walrus". Where one of these words is found
  outside of a transcript, something that was said got there.

Nobody was recorded for this. The voices are those of
[Piper](https://huggingface.co/rhasspy/piper-voices), in the version that `make.py` names:

- In English, `en_US-ljspeech-high` (alice) and `en_US-norman-medium` (bob). Both were trained from
  the beginning on recordings in the public domain: LJ Speech, and readings for LibriVox.
- In Norwegian, `no_NO-talesyntese-medium` for both, raised for alice. It began as the Flemish voice
  `nl_BE-rdh-medium`. The cards of both say that they were trained on recordings under CC0.

The program that speaks, `piper-tts`, is under the GPL, which does not extend to what it says.

`make.py` holds the words. This makes everything again in this directory, and gives the same bytes:

```sh
docker run --rm -v "$PWD":/speech -w /speech python:3.12-slim sh -c '
  pip install -q piper-tts==1.9.3 numpy==2.6.0 onnxruntime==1.32.0 soundfile==0.14.0 soxr==1.2.0 &&
  python make.py'
```

## Twenty talks

How often a speech engine is wrong is measured over many calls, each about something else.
`talks.json` has what is said in them: twenty for English and twenty for Norwegian, of eight lines
each. The two take turns, and alice begins. A plus stands before a line that begins while the other
one still speaks. There are no figures in them, for "10" is not wrong where somebody said "ten".

Their sound is not kept here. The same command with `python make.py talks` at its end makes it in
`talks/`, about 16 MB, and Git ignores that.
