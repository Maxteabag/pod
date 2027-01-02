"""Makes the speech of the simulated callers, and speech.json. How to run it is in README.md."""
import hashlib
import json
import pathlib
import urllib.request

import numpy as np
import soundfile
import soxr
from piper_tts import PiperVoice, SynthesisConfig

HERE = pathlib.Path(__file__).parent
RATE = 16_000
VOICES = "https://huggingface.co/rhasspy/piper-voices/resolve/8d2c956a41f53fda9e69322732b123196795ab29"
VOICE = {"alice": "en_US-ljspeech-high", "bob": "en_US-norman-medium"}

# Each line has a word that appears nowhere else, so that a test can look for it where no word of a
# call belongs. "over" lets a line begin while the one before it is still being said.
TURNS = [
    ("alice", "Good morning, Bob. Did the marmalade arrive in one piece?"),
    ("bob", "Good morning. It did, and the walrus painting came with it."),
    ("alice", "Wonderful. Then we can open the lighthouse on Friday."),
    ("bob", "Friday works for me, if the saxophone player is still free."),
    ("alice", "He is free. I asked him about the rhubarb pie as well."),
    ("bob", "Before that, who is going to pay for the zeppelin ride?", "over"),
    ("alice", "We share it. I pay for the lanterns, and you pay for the porcupine costume."),
    ("bob", "That sounds fair. I will write the thimble list tonight."),
    ("alice", "Please send it before ten, because the periwinkle seeds are nearly gone."),
    ("bob", "I can also bring the telescope, if you want me to.", "over"),
    ("alice", "Yes, please. The children love to look at the chandelier."),
    ("bob", "Then it is settled. I will see you at the aquarium."),
]
# Said one by one, where a test wants them.
OTHERS = {
    "alice-muted": "This sentence about the crocodile is for nobody but me.",
    "alice-before": "I would like to talk about the umbrella factory first.",
    "alice-after": "From here on nobody should write down the volcano story.",
    "alice-back": "Can you hear me again? The tunnel swallowed my dinosaur joke.",
    "bob-before": "The snowflake museum was closed when I went there.",
    "bob-after": "Now that we are alone, the pineapple secret is safe.",
    "bob-back": "I am back. The elevator with the flamingo was stuck.",
}
PAUSE_MS = 900
# Whoever goes on after a shorter one has said it all in one.
OWN_PAUSE_MS = 1_600
OVER_MS = 1_200


def fetched(name: str) -> pathlib.Path:
    language, voice, quality = name.split("-")
    model = pathlib.Path("/tmp") / f"{name}.onnx"
    for end in ("", ".json"):
        path = model.with_name(model.name + end)
        if not path.exists():
            place = f"{language.split('_')[0]}/{language}/{voice}/{quality}"
            urllib.request.urlretrieve(f"{VOICES}/{place}/{path.name}", path)
    return model


def say(voice: PiperVoice, text: str) -> np.ndarray:
    """The same words always sound the same: nothing about them is left to chance."""
    how = SynthesisConfig(noise_scale=0.0, noise_w_scale=0.0, normalize_audio=True)
    parts = [chunk.audio_float_array for chunk in voice.synthesize(text, how)]
    pause = np.zeros(int(voice.config.sample_rate * 0.12), dtype=np.float32)
    sound = np.concatenate([part for each in parts for part in (each, pause)][:-1])
    sound = soxr.resample(sound, voice.config.sample_rate, RATE)
    loud = np.flatnonzero(np.abs(sound) > 0.01)
    margin = RATE // 20
    sound = sound[max(loud[0] - margin, 0) : loud[-1] + margin]
    return sound * (0.6 / np.abs(sound).max())


def main() -> None:
    models = {name: fetched(name) for name in VOICE.values()}
    voices = {who: PiperVoice.load(models[name]) for who, name in VOICE.items()}
    lines = {}

    def keep(name: str, who: str, text: str) -> int:
        sound = say(voices[who], text)
        path = HERE / f"{name}.flac"
        soundfile.write(path, sound, RATE, format="FLAC", subtype="PCM_16")
        lines[name] = {
            "speaker": who,
            "language": "en",
            "text": text,
            "ms": len(sound) * 1000 // RATE,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        }
        return lines[name]["ms"]

    turns, last, ends, counts = [], 0, {}, {}
    for who, text, *over in TURNS:
        counts[who] = counts.get(who, 0) + 1
        name = f"{who}-{counts[who]:02}"
        if over:
            at = last + OVER_MS
        else:
            pauses = [end + (OWN_PAUSE_MS if one == who else PAUSE_MS) for one, end in ends.items()]
            at = max(pauses, default=0)
        ends[who] = at + keep(name, who, text)
        last = at
        turns.append({"line": name, "at_ms": at})
    for name, text in OTHERS.items():
        keep(name, name.split("-")[0], text)
    said = {
        "voices": {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in models.items()},
        "lines": lines,
        "turns": turns,
    }
    (HERE / "speech.json").write_text(json.dumps(said, indent=2, ensure_ascii=False) + "\n")


main()
