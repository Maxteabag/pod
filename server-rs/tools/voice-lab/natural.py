"""Independent held-out synthesizers. Keep model weights outside the repository."""

import argparse
from functools import lru_cache
from pathlib import Path

import numpy as np
import onnxruntime as ort
from fixtures import RATE, trim, write
from piper_tts import PiperVoice, SynthesisConfig
from scipy import signal


class Natural:
    def __init__(self, folder):
        self.speak = lru_cache(None)(self._speak)
        ort.set_seed(47)
        self.voices = {}
        for key, name in [
            ("en", "en_US-lessac-medium"),
            ("nb", "no_NO-talesyntese-medium"),
        ]:
            self.voices[key] = PiperVoice.load(folder / (name + ".onnx"))

    def _speak(self, voice, text, speed, pitch):
        engine = self.voices[voice[:2]]
        # Fixed noise scales for a replayable waveform across runs. Pitch is
        # controlled by the voice model instead of the formant synthesizer.
        config = SynthesisConfig(
            length_scale=165 / speed, noise_scale=0.0, noise_w_scale=0.0
        )
        chunks = [
            a.audio_float_array for a in engine.synthesize(text, syn_config=config)
        ]
        return trim(
            signal.resample_poly(
                np.concatenate(chunks), RATE, engine.config.sample_rate
            )
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("out", type=Path)
    p.add_argument("--voices", type=Path, default=Path("voices"))
    p.add_argument("--seeds", type=int, nargs="+", default=[151, 181])
    args = p.parse_args()
    write(args.out, args.seeds, [6, 7, 8, 0, 1, 2], Natural(args.voices))
