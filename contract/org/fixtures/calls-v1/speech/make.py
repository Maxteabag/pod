"""Makes the speech of the simulated callers, and speech.json. How to run it is in README.md."""
import hashlib
import json
import pathlib
import sys
import urllib.request

import numpy as np
import soundfile
import soxr
from piper_tts import PiperVoice, SynthesisConfig

HERE = pathlib.Path(__file__).parent
RATE = 16_000
VOICES = "https://huggingface.co/rhasspy/piper-voices/resolve/8d2c956a41f53fda9e69322732b123196795ab29"
# Whose voice it is in which language, and by how much it is raised. In Norwegian the two have one
# voice: who speaks is known by the microphone and not by the voice.
VOICE = {
    ("alice", "en"): ("en_US-ljspeech-high", 1.0),
    ("bob", "en"): ("en_US-norman-medium", 1.0),
    ("alice", "no"): ("no_NO-talesyntese-medium", 1.4),
    ("bob", "no"): ("no_NO-talesyntese-medium", 1.0),
}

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
NORWEGIAN = [
    ("alice", "God morgen, Bob. Kom syltetøyet fram i ett stykke?"),
    ("bob", "God morgen. Ja, og maleriet av hvalrossen kom sammen med det."),
    ("alice", "Så fint. Da kan vi åpne fyrtårnet på fredag."),
    ("bob", "Fredag passer for meg, hvis saksofonisten fortsatt er ledig."),
    ("alice", "Det er han. Jeg spurte om rabarbrakaken også."),
    ("bob", "Men før det, hvem skal betale for turen med luftballongen?", "over"),
    ("alice", "Vi deler på det. Jeg betaler for lyktene, og du betaler for pinnsvinet."),
    ("bob", "Det høres rimelig ut. Jeg skriver handlelisten i kveld."),
    ("alice", "Send den gjerne i ettermiddag, for det er nesten tomt for blomsterfrø."),
    ("bob", "Jeg kan ta med teleskopet også, hvis du vil.", "over"),
    ("alice", "Ja, gjerne. Barna elsker å se på lysekronen."),
    ("bob", "Da er det avgjort. Vi sees ved akvariet."),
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


def say(voice: PiperVoice, text: str, raised: float) -> np.ndarray:
    """The same words always sound the same: nothing about them is left to chance. A voice is raised
    by saying it slower, and playing that faster."""
    how = SynthesisConfig(noise_scale=0.0, noise_w_scale=0.0, normalize_audio=True, length_scale=raised)
    parts = [chunk.audio_float_array for chunk in voice.synthesize(text, how)]
    pause = np.zeros(int(voice.config.sample_rate * 0.12 * raised), dtype=np.float32)
    sound = np.concatenate([part for each in parts for part in (each, pause)][:-1])
    sound = soxr.resample(sound, voice.config.sample_rate * raised, RATE)
    loud = np.flatnonzero(np.abs(sound) > 0.01)
    margin = RATE // 20
    sound = sound[max(loud[0] - margin, 0) : loud[-1] + margin]
    return sound * (0.6 / np.abs(sound).max())


def of_talk(talk: list[str]) -> list[tuple]:
    """They take turns, and alice begins. A plus stands before what is said while the other one speaks."""
    turns = []
    for count, text in enumerate(talk):
        who = ("alice", "bob")[count % 2]
        turns.append((who, text[1:], "over") if text.startswith("+") else (who, text))
    return turns


def main(talks: bool) -> None:
    models = {name: fetched(name) for name, _ in VOICE.values()}
    voices = {name: PiperVoice.load(path) for name, path in models.items()}
    lines = {}
    # Names say where the sound is, seen from here.
    place = "talks/" if talks else ""
    (HERE / place).mkdir(exist_ok=True)

    def keep(name: str, who: str, language: str, text: str) -> int:
        voice, raised = VOICE[who, language]
        sound = say(voices[voice], text, raised)
        path = HERE / f"{name}.flac"
        soundfile.write(path, sound, RATE, format="FLAC", subtype="PCM_16")
        lines[name] = {
            "speaker": who,
            "language": language,
            "text": text,
            "ms": len(sound) * 1000 // RATE,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        }
        return lines[name]["ms"]

    def conversation(said: list[tuple], language: str, named: str) -> list[dict]:
        turns, last, ends, counts = [], 0, {}, {}
        for who, text, *over in said:
            counts[who] = counts.get(who, 0) + 1
            name = f"{place}{who}-{named}{counts[who]:02}"
            if over:
                at = last + OVER_MS
            else:
                pauses = [end + (OWN_PAUSE_MS if one == who else PAUSE_MS) for one, end in ends.items()]
                at = max(pauses, default=0)
            ends[who] = at + keep(name, who, language, text)
            last = at
            turns.append({"line": name, "at_ms": at})
        return turns

    said = {
        "voices": {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in models.items()},
        "lines": lines,
    }
    if talks:
        for language, several in json.loads((HERE / "talks.json").read_text()).items():
            said[language] = [conversation(of_talk(talk), language, f"{language}-{number:02}-")
                              for number, talk in enumerate(several, 1)]
    else:
        said["turns"] = conversation(TURNS, "en", "")
        for name, text in OTHERS.items():
            keep(name, name.split("-")[0], "en", text)
        said["turns_norwegian"] = conversation(NORWEGIAN, "no", "no-")
    (HERE / place / "speech.json").write_text(json.dumps(said, indent=2, ensure_ascii=False) + "\n")


main(sys.argv[1:] == ["talks"])
