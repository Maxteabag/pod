# Offline cabin voice replay

This directory scores the Host's shared `clarp-heard` DSP and the iOS
`CabinVoiceDetector` on identical audio. It makes no production calls. A
separate optional experiment transcribes each completed clip locally and
synthesizes a rule-based reply into a timed PCM sink. There is no chargeable
provider, human subject, speaker or microphone in that experiment.

## Prepare the lab

Run on the build VM. Keep generated speech, models and logs in a private
scratch directory outside both repositories. Use Python 3.12 on x86-64 Linux.
The development set uses an offline formant synthesizer. A second synthesizer
and two sets of text provide a check against tuning for one voice. The neural
set has three familiar phrases (0–2) and three unseen phrases (6–8). Break
these out separately when reporting generalization to unseen text. Models are
downloaded once and are not redistributed. Record their hashes.

Build the example on the VM through the workstation wrapper, from
`server-rs/`. Always run the drop step at closeout after copying the example
from the VM workspace into the lab directory.

```sh
BUILDBOX_SEED=0 buildbox-cargo . build --locked --release -p clarp-heard --example acoustic
# VM binary in server-rs/target/release/examples/acoustic
# After finishing all work with this VM workspace:
BUILDBOX_SEED=0 buildbox-cargo drop .
```

The commands below run from the scratch folder on the VM, with this directory's
scripts, the example binary named `acoustic`, and iOS
`ClarpVoice/CabinVoiceDetector.swift` and `ManualTests/Voice/main.swift`
copied there. Use the iOS feature branch matching the detector under test.

```sh
set -eu
export OMP_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1
python3 -m venv env
env/bin/pip install -r requirements.txt
env/bin/pip install --no-deps silero-vad==6.3
mkdir -p voices
env/bin/python -m piper_tts.download_voices --download-dir voices no_NO-talesyntese-medium en_US-lessac-medium
sha256sum voices/*
docker run --rm --network none -u "$(id -u):$(id -g)" -e HOME=/tmp \
  -v "$PWD:/lab" -w /lab swift:6.2 swiftc -package-name Clarp -O CabinVoiceDetector.swift main.swift -o native
env/bin/python fixtures.py dev
env/bin/python fixtures.py tuning --seeds 23 41 --phrases 0 1 2 3 4 5
env/bin/python natural.py natural
env/bin/python audit.py dev tuning natural
for set in dev tuning natural; do
    env/bin/python neural.py "$set"
    env/bin/python score.py "$set" ./acoustic candidate
    env/bin/python parity.py "$set" candidate ./native-replay
    env/bin/python claims.py "$set" candidate
done
```

Use relative paths inside the scratch directory for the containerized Swift
replay. The Python reference model uses only ONNX Runtime. The model package
is installed without its training dependencies. The listening mixes from
`audit.py natural --export` and the matching negatives from
`audit.py natural --controls` also need ffmpeg. They write level-adjusted MP3
copies. These are never used for scoring.

## What changes a decision

A stream has its own filter state, pitch history and adaptive noise floor.
At 16 kHz, each decision consumes 320 samples. The detector compares
300–3400 Hz energy with full-band power, checks all four quarters of the
frame and measures periodicity over a fixed 20 ms window. It follows
falling power quickly and rising power more slowly, especially during
voiced frames. Three strong votes can start speech. Weaker evidence can
sustain it, and the normal hangover is 24 frames (480 ms).

On a wideband input, three diffuse frames or a stationary hiss can defer
the start. A low motor needs 12 observed frames before a small power change
at the same spectral shape can be vetoed. A new spectral edge can use the
preceding votes. A run of weak residual pitch can outlast the speaker.
After 48 frames without distinct speech evidence, it stops extending the
hangover. If that closes the gate while the background persists, a fresh
voiced peak or 24 quiet frames can rearm it. The 8 kHz profile retains its
separate upper-harmonic test because telephone filtering removes much of
the evidence used to recognize wind.

The playback-reference experiment compares 40 ms of synchronized signal
at delays from 0 through 200 ms. A match vetoes acoustic evidence. The
mobile listener still owns the speech boundary, and the Host can use later
speech in a personal Gemini call to defer an action for clarification.
An acoustic edge cannot identify the person speaking or give permission
to act. Compare the same-frame noise control, split count and unfinished
turns alongside each improvement to the missed-start rate.

## Measurement contract

- Each case is 16 kHz mono. The two columns of little-endian Float32 are the
  mic and an optional synchronous far end. Byte offsets and clean utterance
  boundaries (samples, end exclusive) are in `cases.jsonl`. A positive and
  matched negative share the same noise, gain and timing. Check SNR over
  the entire trimmed utterance, pauses included, after subtracting its
  matching control. The sweep uses 20, 15, 10, 5 and 0 dB. The echo sweep is
  speech relative to the delayed, band-limited reflection. Synthetic rain,
  gusts, clicks, road and radio are models, not recordings of a vehicle.
- False trigger rate counts negative clips with one or more starts divided by
  all negative clips. The raw count of starts and total seconds allow a
  per-hour rate too. A hit requires a new start inside the labelled utterance.
  Earlier activity gets no credit. Count splits before the true end, including
  an early final close. Onset and endpoint use decision times, never backdated
  timestamps. The endpoint distribution is conditional on an in-window hit
  and a corresponding last close at or after the end. Always show the coverage
  alongside percentiles. The decision at the exact start sample consumed no
  speech and is an early edge. A split can have a valid later endpoint.
- The vehicle group excludes radio and echo. Background speech is speech to
  both detectors. Unreferenced radio remains a hard negative. Only the echo
  replay has the synchronized far end, giving it more information than the
  microphone-only neural proxy. The live speaker policy remains half duplex.
- The offline neural model produces 32 ms posteriors. Use every eighth posterior
  to mimic 4096-sample decisions with start 0.55, negative threshold 0.4 and
  800 ms silence. These thresholds follow the pinned iOS segmentation code
  (0.4 plus its default 0.15 offset). It is a cadence proxy, not the CoreML
  graph. Neither detector's sample-clock latency includes device I/O, Smart
  Turn, retraction, recognition, model response, synthesis or network time.
- Playback claim timing uses the same neural events in both arms and models
  the default 405 ms hold. Three prior quiet neural decisions, an inactive
  acoustic gate at chunk entry, a start probability of at least 0.75 and
  three high-periodicity frames in the current chunk are required for
  credit. At least one of the last three 20 ms frames needs speech-band
  first-difference energy above 0.045 of the band energy. On telephone
  input, an alternative is periodicity of at least 0.8 above 740 Hz
  with more than a tenth of the energy in those upper harmonics. A
  steady low note keeps the normal wait. Capture still begins at the
  original threshold. A radio or second speaker can still qualify. This is a scheduled reversible pause, not an
  assertion that the speaker has gone silent. The app uses the user's actual
  sensitivity and rechecks the echo policy on expiry. Always report controls
  whose pauses move earlier, as well as changes to the trigger count.
  The simulation censors starts whose baseline deadline falls beyond EOF.
  It counts false events and clips with accelerated false events separately.
  Under these settings the earliest possible neural close is 1280 ms after
  onset. Both waits expire first by construction. These paired schedules
  quantify lead time only. They cannot demonstrate cancellation or unchanged
  real-world false-trigger risk after a route change or mute.
- The datasets reuse signals across levels. Increasing the number of mixes
  does not increase the number of independent people or rooms. Never report
  confidence intervals based on independent clip assumptions.

## Paced measurements

A continuous run passes whole cases back-to-back through one process with no
detector reset, applying a seeded gain from −9 to +4 dB. Use an absolute UTC
expiry. The exclusive output file prevents overwriting a prior run. The log
includes lag beyond the 20 ms frame budget and resident pages. The scheduler
can catch up after stalls. Frame count is not a claim of real-time reliability.

```sh
env/bin/python soak.py ./acoustic run.jsonl dev tuning natural --until "$END_UNIX_SECONDS"
```

To compare a second detector with a completed run, reproduce the original
input order and full-precision gains from the original seed. The defaults
use seed 732. Preserve the order of input directories and their PCM.

```sh
env/bin/python soak_replay.py ./acoustic run.jsonl dev tuning natural > comparison.json
```

The comparison uses a single detector process without resets. It rejects
changed metadata, gains or invalid edges, and reports the input, trace and
executable hashes with the number of changed cases and up to five examples.
Check the reported frame and case counts against the terminal soak record.
An interrupted trace can contain a valid prefix. Only the original run
measures pacing, memory use and wall-clock stalls.

For the response experiment, create a second environment so the recognizer
cannot change the DSP dependencies. Acquire the multilingual tiny model
before timing. Keep all outputs local. The warm model uses CPU int8,
single-threaded greedy decoding, no hotword or language hint. No answer is
credited to an empty transcript, early endpoint, missed or open turn.
The measured first buffer contains synthesized speech, including the real
synthesizer's leading silence. Check the recognized text and reply separately
for usefulness. The timing field "timed" counts any nonempty synthesized reply. The separate
intentMatch flag compares a response class against the fixture label. It is
not a word error rate or proof of fulfilling a command. A generic request to
repeat never matches a command.

```sh
python3 -m venv stt
stt/bin/pip install faster-whisper==1.2.1
stt/bin/python -c 'from faster_whisper import WhisperModel; WhisperModel("tiny", device="cpu", compute_type="int8", cpu_threads=1, download_root="asr")'
HF_HUB_OFFLINE=1 env/bin/python conversation.py natural ./acoustic stt/bin/python > response.jsonl
```

The iOS branch has separate manual replays for microphone ownership and
the short-reply playback ring. Run those in their documented Swift environment.
Neither Linux replay exercises a phone's audio session or Bluetooth route.

## Narrowband comparison

An 8 kHz source can hide the high-frequency energy of wind. This replay
compares the normal detector with the narrowband profile on an identical
microphone stream. The iOS app uses the profile only when its actual input
rate is at most 8 kHz. All downstream samples are still 16 kHz mono.

```sh
env/bin/python narrowband.py
env/bin/python score.py hfp ./acoustic standard
env/bin/python score.py hfp ./acoustic telephone --narrowband
env/bin/python parity.py hfp telephone ./native-replay --narrowband
```

This separate experiment uses different phrases and seeds, a variable
passband, an 8 kHz round trip and alternating companded and linear paths.
Its SNRs are target levels before the nonlinear stage. This models a narrow
speech channel without emulating a specific device or Bluetooth codec.
`audit.py` requires additive, sample-aligned stems. Only run it on the main
linear fixtures, not the nonlinear or resampled stressors.

### Narrowband traffic and speech

Use the same two neural voices as the main set. A second narrowband group
adds nine different prompts spoken by both synthesizers, moving traffic,
double horns and horns with overtones. Each waveform is filtered, sampled
at 8 kHz and converted back to 16 kHz. The mixer chooses a companded or
linear signal path independently for each scene. Paired positive and
negative observations use the same path.

```sh
env/bin/python telephone.py telephone
env/bin/python neural.py telephone
env/bin/python score.py telephone ./acoustic candidate --narrowband
env/bin/python parity.py telephone candidate ./native-replay --narrowband
env/bin/python claims.py telephone candidate
```

The built-in audit checks the PCM layout and matched controls, allowing
the interpolation filter's 20-sample support on either side of the
speech window. The reported minimum, median and maximum SNR error include
nonlinear distortion. The speech-band targets are 20, 10 and 0 dB.
A start inside a labelled window is ambiguous when the same sound also
makes its paired control fire. Inspect first-start errors separately.

## Delayed competitors and changing conditions

A quiet startup can hide a false pause that would appear later in the call.
Use the independent speech set from above as the source. Run each group in a
fresh process, from a scratch directory with no previous group of that name.

```sh
for group in challenge late extra; do
    env/bin/python stress.py "$group" --natural natural
    env/bin/python neural.py "$group"
    env/bin/python score.py "$group" ./acoustic candidate
    env/bin/python claims.py "$group" candidate
done
```

- `challenge` contains 288 pairs. It mixes a delayed radio or echo with the
  intended voice, steady road noise, a tunnel gain change, narrowband input,
  engine harmonics, door-like impacts or −48 dBFS speech. The plain detector
  in this replay shows why rate selection matters on telephone inputs.
- `late` contains 120 controls with a delayed radio or echo under changing
  road, cabin or rain noise. It has no intended speaker.
- `extra` contains 48 nearby utterances and 96 filtered versions as unwanted
  broadcasts or reflections. It changes the seed, start times and paths but
  shares the source voices and phrases. These groups have no matched
  negative, so use per-scene counts instead of paired SNR subtraction.

All three groups withhold the far end. Their echo tests model unintended
leakage on a route that appeared isolated. Report the number of controls with
an earlier pause separately from the total number of false starts. A later
voice can pass both gates. No detector here recognizes the speaker.

## Word timing and recognition overlap

Both timed runners record `firstMs`, when the first 20 ms output block with
audible energy inside the first synthesized word has been delivered. They
also record `throughWordMs`, through its last active sample. Use the
synthesizer's WORD events and a threshold of 1.2% of the utterance peak.
The next word marker bounds the first word. For a one-word reply use the
end of the audio, excluding trailing silence. These are software output
times. The sink cannot establish intelligibility through a device.

For a paired test on English utterances, install the optional decoder into
its own directory. Run the following in the VM scratch directory after
generating the independent speech set above. The model is downloaded once.

```sh
env/bin/pip install --target=decoder vosk==0.3.45
name=vosk-model-small-en-us-0.15
curl -fsSL "https://alphacephei.com/vosk/models/$name.zip" -o english.zip
echo '30f26242c4eb449f948e42cb302dd7a686cb29a3423a8367f99ff41780942498  english.zip' | sha256sum --check -
env/bin/python -m zipfile -e english.zip .
PYTHONPATH=decoder env/bin/python overlap.py natural ./acoustic "$name" > pairs.jsonl
```

In one arm a decoder receives the utterance at the end. In the other it
starts with one second of preroll when the detector opens and continues
as microphone packets arrive. Both arms feed 20 ms packets, require the same
PCM digest for a valid turn, and wait for the endpoint and final transcript
before synthesis. The model is warm, with no grammar or transcript hints.
Alternate which arm runs first. Use the paired distribution of first-sound
differences, report the count of faster and slower pairs, and count
`intentMatch` with each timing threshold over **all** attempts.

Compare actual returned words with the literal source prompts in the
main speech sets. Report both exact utterances and token error rate.
The scorer normalizes case and apostrophes, ignores bracketed sound
annotations and uses word-level edit distance. Failed attempts count as
all reference words deleted. The timed-only subset is reported separately.
Pass a single output from the same fixture group to each invocation.

```sh
env/bin/python accuracy.py response.jsonl
env/bin/python accuracy.py pairs.jsonl --mode batch
env/bin/python accuracy.py pairs.jsonl --mode stream
```

This set covers 64 English turns using only two commands. It cannot validate
multilingual recognition. Do not compare its ASR times directly with those of
the multilingual experiment. In both timing traces `asrMs` measures the
wall time after the end decision through transcript delivery, including
detector teardown and any IPC. Streaming can do some recognition earlier.

## Harmonics and passing vehicles

```sh
env/bin/python motor.py motor
env/bin/python audit.py motor
env/bin/python neural.py motor
env/bin/python score.py motor ./acoustic candidate
env/bin/python claims.py motor candidate
```

These 240 pairs have six additional phrases, two voice settings, five SNRs
and four disturbances. An idling motor and a changing engine note have
moving fundamentals and several harmonics. A fan combines periodic blades
and broadband air. A short two-note horn can resemble a voice even to the
neural model. These are deliberately hard challenges. Keep them separate
from the main group and disclose the negative results. Speech claims only
move the deadline of a reversible pause after an existing neural decision.

### Unseen engine notes and immediate speech

Generate the six validation phrases at seeds 3131 and 8933 separately
from the original motor set. Start a new process for each group. The cold
start test uses the independent neural voices with the initial noise removed
up to the last complete frame before the first word.

```sh
env/bin/python motor.py holdengine --validation
env/bin/python stress.py cold --natural natural
for group in holdengine cold; do
    env/bin/python audit.py "$group"
    env/bin/python score.py "$group" ./acoustic candidate
    env/bin/python parity.py "$group" candidate ./native-replay
done
```

The two groups contain 240 and 132 matched pairs. A decline in aggregate
misses alone can mask a different speaker being lost. Compare each
previously detected utterance for lost or later starts, extra splits and
unfinished or later ends. Preserve unwanted earlier playback pauses as
errors. Compare against a fixed baseline on identical microphone samples.

### Delayed playback and changing traffic

The playback comparison varies the start of the far end independently
of the microphone. It tests the microphone history before the first
nonzero playback frame. Quiet loudspeaker input still advances time.
The 216 cases include playback alone, repeat tones and two different
frequencies. A pure echo is never allowed to cause a start.

```sh
env/bin/python delayed.py ./acoustic ./native-replay --make
```

Omit `--make` on later runs to reuse the same two-channel fixture. Each
implementation returns events and onset credit for every 20 ms frame.

To challenge the harmonic detector, synthesize nine new phrases using
the two neural voices, at two seeded rates, with three signal-to-noise
levels. This set has 270 matched pairs. Each simulated source changes
over time. The examples include a gear change, a speeding fan, a passing
vehicle, a compressor switching in and two short horn sounds.

```sh
env/bin/python traffic.py traffic
env/bin/python audit.py traffic
env/bin/python neural.py traffic
env/bin/python score.py traffic ./acoustic candidate
env/bin/python parity.py traffic candidate ./native-replay
env/bin/python claims.py traffic candidate
```

Run the detector with a separate label for each version on the same
fixtures. Keep hits that started within the phrase separate from early
starts. Inspect the two times for each previously detected phrase and
the exposure to newly accelerated unwanted interruptions, even when
the overall counts improve.

### Silence before the first close

```sh
env/bin/python hold.py natural ./acoustic > first-close.json
```

The replay requests `--continuous` from the Rust example. Its final
diagnostic column then contains the raw continuous evidence, before the
extra high-frequency test for interruption credit. A zero during speech
means the silence counter advanced. In the ordinary output the last column
is eligible credit, which can be zero even on a strongly periodic note.
Keep the two outputs separate.

For a fixed first valid start, `hold.py` measures when one through 24
consecutive weak frames would complete. Each output delay is relative to
the labelled end. Negative values cut speech short. A null means that
no eligible first start or close was observed. The values are a replay
of the first decision only. Later re-entry and the effect on a conversation
require independent measurements. Compare 480 ms with shorter holds by
counting newly premature closes as well as median delay on intact turns.

### Same-frame controls and individual regressions

Score the same data directory twice with distinct labels. Compare the two
frame traces before interpreting their aggregate rates.

```sh
env/bin/python score.py traffic ./baseline prior
env/bin/python score.py traffic ./acoustic selected
env/bin/python compare.py traffic prior selected > traffic-change.json
```

The comparison records lost and recovered detections, changes in splits
and early starts, later or missing endpoints, and changes to negative clips.
It also counts first in-window starts occurring on the same frame as a
start on the matched control. A coincidence is an attribution warning.
The `negativeActiveSeconds` pair measures how long the detector was open
on controls. Each edge takes effect at its frame's end. An activation
which never closes counts only through the actual end of input.
Both hits stay in the original accuracy and timing distributions.

### Native endpoint traces

The iOS repository's `ManualTests/Voice/Endpoint` produces newline-delimited
model results. Use the same PCM and manifest for its input and the scorer.
Concatenate neither partial generations nor different observation lengths.
Supply one or more disjoint traces that together cover every clip exactly
once. Keep stdout free of build messages and use unique output filenames.

```sh
env/bin/python native.py natural apple/*.jsonl > apple-summary.json
```

The scorer checks the sample clocks, labels, edge order, posteriors,
confirmation delays and aggregate coverage. The optional twelve-chunk
silent continuation contributes only to the separate extended timing
measurements. The original exposure time stays unchanged. A detected
end, a speculative transcription and an irrevocable turn are different
events. Report how many utterances reached each before quoting latency.

To check a later acoustic rule against a fixed set of measured neural starts,
score both detector binaries on the identical PCM with `score.py`. The first
must be the acoustic version used during the native replay. Keep the original
and candidate `.npy` files beside the manifest, for example as `earlier.npy`
and `candidate.npy`.

```sh
env/bin/python native.py natural apple/*.jsonl --compare-credit earlier candidate > schedule.json
```

The comparison requires every eligible baseline deadline to reproduce the
Apple trace. Both versions must also have identical frame power, band fraction
and periodicity, so this check applies to changes in decision rules only.
It reports the projected pause times with the same model
probabilities, the count of earlier and later first hits, and each changed
clip by byte offset. The capture graph, semantic completion and audio device
are outside this comparison. It excludes the synchronized echo group because
the Apple replay has only microphone audio. Use one silence duration per run.
The default for older traces without a recorded silence duration is 800 ms.

### mSBC codec

This optional comparison uses the [mSBC mode of the SBC encoder](https://ffmpeg.org/doxygen/trunk/sbcenc_8c_source.html)
in the offline audio library. Use a separate environment for PyAV. Its
codec build must include the SBC encoder and decoder.

```sh
python3 -m venv codec
codec/bin/pip install av==19.1.0 numpy==2.5.5
codec/bin/python msbc.py natural coded
cmp natural/cases.jsonl coded/cases.jsonl
env/bin/python neural.py coded
env/bin/python score.py coded ./acoustic coded
env/bin/python parity.py coded coded ./native-replay
env/bin/python claims.py coded coded
```

Each microphone clip goes through a fresh 16 kHz mono encoder and decoder.
The tool checks 120 samples per packet and verifies every encoded frame.
Three calibration signals measure delay by correlation. The original
timestamps stay fixed so the delay counts against the detector. The far
end, when present, is left untouched. `codec.json` records the number
of samples at the PCM rails, input configuration, versions, output digest
and distribution of changes to the paired difference. That difference
includes coding artifacts. The SNR label remains the original mix level.
No radio transport or physical headset participates.

### Timing a synthesized reply through the speech buffer

Use the English decoder setup above. Prepare the production Swift speaker
worker as described in the matching iOS repository under
`ManualTests/Voice/RoundTrip`. Run both processes on the same Linux VM.

```sh
PYTHONPATH=decoder env/bin/python rendered.py natural ./acoustic "$name" ./native-speaker --control
PYTHONPATH=decoder env/bin/python rendered.py natural ./acoustic "$name" ./native-speaker > rendered.jsonl
```

The first command checks the pipe, the clock and a partial last packet
with two tones. Only the first lies inside the test word. The second
command streams microphone packets to the local decoder and renders
each completed answer twice. One queue receives all audio immediately.
A second receives 40 ms at a time, starting at time zero. Neither queue
receives its end signal until the last packet. The pre-roll, rebuffering
and drain behavior are from the production Swift implementation.
The worker compares every rendered sample and both active boundaries
of the first word. The two timing objects are `burst` and `paced`.
Both share the same input, recognition, reply and synthesis times.
Their difference isolates the packet schedule under the sampled load.
These timings use 10 ms output blocks, unlike the simpler 20 ms sink.

## Recorded vehicle backgrounds and read speech

These optional inputs include human speech. Keep the source files and
mixes in private scratch storage. Only numerical results and attribution
are needed for reporting. `recordings.json` pins sources, download hashes,
credit and decoded sample hashes. The preparation step fetches the
public previews, an archive and two language test sets. It verifies the
files before decoding. Use `--offline` for a second run with cached inputs.
The samples here were decoded with FFmpeg 9.0.2. Container metadata can
vary, so compare raw sample digests if a WAV file hash changes.

- [DEMAND](https://zenodo.org/records/1227121) by Joachim Thiemann,
  Nobutaka Ito and Emmanuel Vincent supplies TCAR channel 1 under
  [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/).
  The first experiment uses excerpts of that single channel.
- The Freesound recordings are CC0. The manifest links to the individual
  authors. We downmix each public MP3 preview to 16 kHz mono PCM16.
  `window` and `desert` are separate drives by the same recordist.
- [FLEURS](https://huggingface.co/datasets/google/fleurs) from Google
  supplies the Norwegian Bokmål and US English read utterances under
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
  We select whole recordings from distinct splits, estimate their active interval, trim
  and scale, then mix with selected backgrounds. No speaker IDs are used.

Run the source step on a network-enabled machine with curl and FFmpeg.
Transfer just the verified files and manifests needed for offline scoring.
Keep generated sets outside the checkout. Allow several GB per cohort.

```sh
env/bin/python recordings.py sources both
env/bin/python recorded.py known --natural natural --tuning tuning --seed 65131 \
  --recording passenger sources/cabin.wav --recording open-window sources/window.wav
env/bin/python recorded.py vehicles --voices voices --seed 50893 \
  --recording highwind sources/highwind.wav --recording mountain sources/mountain.wav \
  --recording highway sources/highway.wav --recording van sources/van.wav
env/bin/python recorded.py drives --controls-only \
  --recording wipers sources/wipers.wav --recording street sources/street.wav \
  --recording desert sources/desert.wav --recording series sources/series.wav \
  --recording honk sources/honk.wav --recording twice sources/twice.wav
env/bin/python human.py discovery sources/discovery.json --seed 381143 \
  --recording open-window sources/window.wav --recording highwind sources/highwind.wav \
  --recording highway sources/highway.wav
env/bin/python human.py validation sources/validation.json --seed 94607 \
  --recording wipers sources/wipers.wav --recording street sources/street.wav \
  --recording desert sources/desert.wav
for g in known/paired known/unscaled vehicles/paired vehicles/unscaled drives/unscaled discovery validation; do
  env/bin/python score.py "$g" ./baseline before
  env/bin/python score.py "$g" ./acoustic after
  env/bin/python parity.py "$g" after ./native-replay
  env/bin/python compare.py "$g" before after > "$g/changes.json"
done
for g in discovery validation; do
  env/bin/python prompt_effects.py "$g" before after > "$g/effects.json"
done
```

The speech manifests are deterministic across runs. Per language the first
cohort has four recordings from each duration range of 3–7, 7–11 and
11–16 seconds and each of the two corpus labels. The next has twelve of
each label across 3–16 seconds and no repeated sentence ID within the
language across cohorts. A new prompt can still share a reader with
another prompt. Treat validation as a development set for any rule chosen
after seeing its scores. Do not generalize these estimates to all drivers.

The speech labels use three above-threshold 10 ms bins in a five-bin
window, with a 10 ms margin. The local threshold is three times the
10th-percentile amplitude, bounded between 2% and 10% of the 95th-percentile
amplitude. The SNR is measured over the complete trimmed span including
internal pauses. Each utterance supplies one clean pair and one pair at
20, 15, 10, 5 and 0 dB on each background. The same crop serves all five
levels. The reference digests for discovery and validation are
`38323db5eb8ddaab54aec42267a372d8bdf75e437560e3727c4e2197c422f6b7`
and `c84391c1ac4c7991a26bcb5511a6d7c24d2edc7a8187bb964074f255a40675e1`.

A single complete capture starts inside the speech interval, reaches its
end and has no other start. A new split can follow a recovered start.
Report affected controls, total control starts, time active, missed and
early starts, splits, observed closes and single complete captures together.
The bootstrap draws whole recordings with replacement within language,
keeping each prompt's mixes and controls together for 2,000 draws. Its
intervals describe variation across these prompts at the measured noise
levels. Only the unscaled recordings count toward unique drive duration.
Incidental sound, including possible distant speech, remains in the beds.

### Independent check on three more drives

The first two sets use the published test partition. Reserve a separate
set from the development partition until a candidate is fixed. This set
uses 48 other sentence IDs, no shared ID across languages, and the same
language and sex-label counts as validation. The three additional drives
include an open passenger window on gravel, passing wind and wet pavement.
The order below fixes the offsets. Keep all observations including any
increase on a previously unaffected recording.

```sh
env/bin/python recordings.py sources independent
env/bin/python human.py independent sources/independent.json --seed 53447 \
  --recording airflow sources/airflow.wav --recording wetroad sources/wetroad.wav \
  --recording gravel sources/gravel.wav
env/bin/python score.py independent ./baseline before
env/bin/python score.py independent ./acoustic after
env/bin/python parity.py independent after ./native-replay
env/bin/python compare.py independent before after > independent/changes.json
env/bin/python prompt_effects.py independent before after > independent/effects.json
```

## Wind, hesitation and two requests

```sh
env/bin/python gusts.py wind-a --seed 20401
env/bin/python gusts.py wind-b --seed 30803
for g in wind-a wind-b; do
  env/bin/python score.py "$g" ./acoustic current
  env/bin/python parity.py "$g" current ./native-replay
done
env/bin/python dialogues.py conversations --voices voices --seed 28663
env/bin/python score.py conversations ./acoustic current
```

Each wind group contains 180 independent twenty-second clips. Each
conversation includes a pause inside a sentence, a fading final word, or
two distinct requests. Use the iOS Endpoint replay for the same cases,
in manifest order, once per silence setting. Use the 800 ms default first
and keep 500 and 250 ms traces in separate folders. Pass zero-padded,
ordered JSONL files with no logging on stdout.

```sh
for ms in 800 500 250; do
  env/bin/python dialogue_score.py conversations apple-dialogues/"$ms"/*.jsonl \
    --trace current --output "dialogues-$ms.jsonl"
done
```

A span needs an in-window first-clause onset and a close after the last
word but before the next request. The score distinguishes neural
segmentation, eligibility for speculative transcription and the final
local decision. An unfinished recording at EOF is counted separately.
The `under700` field is about release of a capture. It excludes the reply.
For a single-utterance manifest replayed with `--silence-tail`, pass
`--tail-chunks 12` to the scorer. This adds 3.072 seconds of digital
silence. Count finalizations after the original file separately and keep
that artificial tail out of recorded exposure.

## Timing through the Realtime adapter

The `turn_exchange` example runs the Host's Realtime state machine over
anonymous pipes. Use only synthetic test material. The stand-in sends
scripted setup, speech, commit and output events. The local decoder
recognizes the actual PCM forwarded by the adapter. A rule-based response
goes through speech synthesis, the same adapter and the portable Swift
renderer. No external provider is contacted. This exercises the protocol
and output code without WebSocket latency, network inference, a phone,
a loudspeaker or a microphone. The live provider owns its own endpointing.

```sh
# From the workstation's server-rs directory. Copy the VM example out before cleanup.
BUILDBOX_SEED=0 buildbox-cargo . build --release --locked -p clarp-oracle --example turn_exchange
BUILDBOX_SEED=0 buildbox-cargo drop .
# On the offline analysis VM with the English decoder and Swift speaker above.
PYTHONPATH=decoder env/bin/python turn_exchange.py natural ./acoustic ./turn_exchange \
  ./native-speaker "$name" --limit 64 > exchange.jsonl
```

A silent control, a mismatched response, a late packet, partial last
packet and unscored spoken warm-up run before the timed cases. Each 20 ms
microphone packet crosses the 24 kHz PCM16 boundary with packet-local
linear interpolation. The decoder sees the returned 16 kHz samples only.
Both directions require byte-exact wire payloads. Replies are exchanged in
40 ms packets before the two renderer simulations. Report `firstMs` and
`throughWordMs` for both burst and paced delivery, together with the valid
endpoint count, exact transcript and command accuracy, max scheduler delay
and missed render deadlines. The paired renderer clocks overlap. Do not
sum the two times or credit a generic request for repetition as a success.

### Scripted Done

To measure completion when a speaker explicitly ends a request, use the
same inputs and the same two players. This comparison scripts a button
after the labelled end. The actual decoder hears the original speech and
the microphone packets up to the first boundary. A press can request a
commit only after speech has started. If the acoustic end is earlier or
falls on the same packet, keep the automatic result. An early, invalid
closure still counts against that option.

```sh
PYTHONPATH=decoder env/bin/python turn_exchange.py natural ./acoustic ./turn_exchange \
  ./native-speaker "$name" --limit 64 --done-delay-ms 80 220 > button.jsonl
```

Expect 128 lines in alternating order by case. Pair by seed, phrase, noise
and SNR and separate by `doneDelayMs`. `boundary` reports the source of the
actual end. Check the packet count against the earlier of the original end
and the first 20 ms block reaching the scheduled button time. A paired
wire digest must agree up to that boundary. `--offset` skips a specified
number of complete cases in the shuffled order, preserving which delay
goes first. A cut within the last word and the time a real driver needs
to reach a button are outside this experiment.

The 700 ms measurement starts at the labelled end of sound, including
the time to the simulated press. Credit a complete word only when
`timed` and `intentMatch` are both true and the selected renderer’s
`throughWordMs` is below 700. Use `accuracy.score` to count how many
successful turns also preserve every normalized word in the request.
Report the proportion over all attempts separately from percentiles
over timed replies. The use of a known end for this button means this
experiment cannot substantiate faster hands-free speech detection.

## Continuous drives

A background that keeps the detector open can hide a whole request.
Use twelve complete road recordings, paired with the same audio and
gain without the requests. Each recording starts with fresh state.
There are no resets between requests on a drive. Use the clean rows
from the two synthetic voice families generated above.

```sh
env/bin/python recordings.py sources ambient
env/bin/python drive.py generate synthetic-drives sources natural tuning --seed 259351
env/bin/python drive.py score synthetic-drives ./baseline before
env/bin/python drive.py score synthetic-drives ./acoustic after
env/bin/python parity.py synthetic-drives after ./native-replay
env/bin/python drive.py compare synthetic-drives before after > synthetic-drives/changes.json
```

The reference mix has 436 requests in 24 files with 2,664.58 seconds
of control exposure. The generator checks each label, reconstructs the
speech by subtraction, verifies SNR within 0.001 dB and hashes the PCM.
Its 0 to 20 dB cycle uses the background level during the request.
An intact turn needs a new start inside the request, one close after
its end but before the next request, and no open capture at onset.
A missing new start and an already open capture can coincide. A
`collision` marks a start at the very same frame on the paired control.
Inspect those separately before attributing a start to speech. Compare
both time open and the number of false starts. Count an unclosed span
through the last sample only. Keep scores by drive as well as totals.

### Long recordings with human speech

For the last continuous check, the training partition supplies 48 fresh
utterances with distinct prompts, balanced across two language and two
recording labels. No parameters are trained from these files. Each of the
two seeded orders uses all twelve earlier tracks and five new ones.
The added tracks include a phone recording of bumps, indicators and brakes,
a start and departure, stop-and-go driving in rain and an outdoor underpass.
The source manifest credits all recordings. The optional source step
downloads about 3.34 GB of speech archives. The mixed PCM occupies about
1.2 GB per order.

```sh
env/bin/python recordings.py sources drives
for seed in 93113 180271; do
  dst="human-drives-$seed"
  env/bin/python drive.py recorded "$dst" sources sources/unseen.json --seed "$seed"
  env/bin/python drive.py score "$dst" ./baseline before
  env/bin/python drive.py score "$dst" ./acoustic after
  env/bin/python parity.py "$dst" after ./native-replay
  env/bin/python drive.py compare "$dst" before after > "$dst/changes.json"
done
```

The reference orders contain 391 and 382 requests and 4,701.4 seconds of
controls each. They reuse recordings. Treat these as two placements on the
same material. Report the five new backgrounds separately. The paired
comparison lists previously intact utterances lost and new ones recovered.
A much later release can score intact if it precedes the next request.
Inspect the delays too.

### Estimated speech boundaries

Some low-frequency bumps can move an energy label later than the last
spoken sound. Preserve the primary comparison. To check sensitivity,
re-estimate the boundaries on the original isolated recordings. Use a
fourth-order high-pass filter forward and backward at 100, 150 and
300 Hz. The second command below can shorten the labelled end only. It
changes neither the mixture nor the delivered samples. The speech start
stays fixed. Compare the same events again, including any newly lost
turns on each set of boundaries.

```sh
HF_HUB_OFFLINE=1 env/bin/python end_labels.py markers sources/unseen.json \
  --split train --recognizer stt/bin/python > training-labels.jsonl
env/bin/python end_labels.py score human-drives-93113 before after training-labels.jsonl
env/bin/python end_labels.py score human-drives-180271 before after training-labels.jsonl
```

The first pass also returns the last 32 ms speech score of at least 0.55
from the portable neural model and optionally an offline word timestamp
from the warmed multilingual recognizer. Omit `--recognizer` to skip that
worker. Only consider the latter when the last two normalized words
match the original text and final-word probability is at least 0.6.
The script never prints that text. These are independent estimates.
Neither implies a hand-verified phonetic boundary. For the shorter
recorded sets, use `--split test` with discovery or validation and
`--split dev` with independent, each with its own source manifest.
The same scoring command takes either a paired set or continuous drives.

### Additional machinery controls

```sh
env/bin/python traffic.py machinery --voices voices --check
env/bin/python audit.py machinery
env/bin/python score.py machinery ./baseline before
env/bin/python score.py machinery ./acoustic after
env/bin/python parity.py machinery after ./native-replay
env/bin/python compare.py machinery before after > machinery/changes.json
```

The two default check seeds are 82629 and 73037. This adds six new phrases,
six distinct scenes and all five SNR levels for 360 pairs. The new scenes
include a downshift, heating fan, stop and restart, high motor whine,
a blower in wind and an indicator in rain over a changing engine.
Always count every control start, including additional starts on a control
that had already triggered. Check for missed and later positive onsets,
unfinished turns and splits even when the total number of triggers falls.

### When the microphone opens in the middle of a voice

A stationary motor can fool a detector in its first few frames. Waiting
for the background to settle also delays someone who started speaking
before the microphone was ready. Keep both cases in the comparison.

```sh
env/bin/python cold_voice.py cold-human sources/discovery.json \
    sources/validation.json sources/independent.json
env/bin/python score.py cold-human ./baseline before
env/bin/python score.py cold-human ./acoustic after
env/bin/python parity.py cold-human after ./native-replay
env/bin/python compare.py cold-human before after > cold-human/changes.json
```

Seed 1124753 creates 2,016 pairs from 144 source files. Each recording
contributes two 640 ms excerpts. One starts at the estimated leading edge.
The other begins at the strongest sustained 80 ms interval near the start,
after skipping the first 100 ms. Strength is the power in the quietest
10 ms bin of the interval. Each excerpt has 800 ms of trailing background.
The clean condition uses silence. Both simulated fans run from the first
sample, over a 40–250 Hz road bed at 20, 10 and 0 dB speech-to-noise ratios.

Read `cut`, `sourceSha` and `sourceSample` in the manifest to distinguish
the two excerpts. Report controls that trigger, misses and the delay of
each paired onset separately for each cut and background. The acoustic
start at the artificial cut is the target. A clipped vowel and its trailing
silence cannot measure the endpoint of the original utterance.

### Fixed language versus automatic recognition

Use the `response.jsonl` from the 192 timed attempts and a paired English file
from `overlap.py` on the identical source audio. The unpaced comparison
keeps all failures. It reconstructs the first closed speech interval, with
the original priming frame and one second of pre-roll. It checks the
recognizer input hash against every paired English attempt. Each additional
decoder gets a constant language on the whole set without access to the
prompt or expected language per clip.

```sh
HF_HUB_OFFLINE=1 env/bin/python language_replay.py natural ./acoustic \
    stt/bin/python response.jsonl pairs.jsonl fixed-languages.jsonl
```

The two forced options are Norwegian (`no`) and English (`en`). In this
text-only comparison, `timed` marks a nonempty decoder answer, keeping the
same row convention as the primary run. The new arms do not measure latency.
Use a new output file for a different decoder, model or fixture generation.
A partially completed file can resume if its prior case order and input
hashes match. No recognized text is written to the additional results.
This experiment does not compare cloud providers.

### Microphone capture with a changing playback reference

The extra speaker-path test starts with the twelve clean recordings from
`natural`. Each has a different assistant utterance. It pairs the microphone
mix with an identical control lacking the driver. The six simulated paths
are a fixed delay, motion, saturation, strong reflection, missing playback
samples and a long delay. Two seeds (52817 and 90359) and 0, 10 and 20 dB
of speech relative to the returning speaker give 432 pairs. The control
includes no other ambient noise. The `path` field distinguishes conditions.
The `echo` label keeps them out of the generic vehicle aggregate.

```sh
env/bin/python echo_paths.py paths natural
env/bin/python score.py paths ./acoustic raw
env/bin/python parity.py paths raw ./native-replay
```

The optional calibration experiment estimates a transfer function from
two seconds of simulated prior noise and pickup on the same synthetic
route. The estimator never receives the true delay or test speech.
The reference is shifted so that the strongest path can fall inside the
search window. The filter variant also applies a short, causal estimate
of the impulse response. The stale variant deliberately reuses an estimate
from another path. These operations leave every microphone sample intact.

```sh
for mode in delay filter stale; do
    set="paths-$mode"
    env/bin/python echo_calibration.py "$set" natural paths "$mode"
    env/bin/python score.py "$set" ./acoustic adjusted
    env/bin/python parity.py "$set" adjusted ./native-replay
    cp paths/raw.npy "$set/"
    env/bin/python compare.py "$set" raw adjusted > "$set/changes.json"
done
```

The probe and route information are private lab inputs. No calibration
signal is sent to a device. This analysis cannot justify recording over the
phone's built-in speaker. A missing reference or a changed route can leave
the microphone with unrelated sound.

### Capture-rate and wire sensitivity

Use only the synthetic vehicle clips in the audited 16 kHz `natural`
corpus. For the optional Apple paths, copy the paired `.pcm` and `.jsonl`
exports from the iOS manual converter replay to `captures`. Each file pair
belongs to one microphone rate. Keep these measurement inputs out of git.
A complete file has 624 clips. The two additional 48 kHz press files have
64 clips each. They contain a separate end-of-stream drain, which can
differ from the first samples that a continuing converter would emit.

```sh
env/bin/python transport.py natural ./acoustic original.json original
env/bin/python transport.py natural ./acoustic pcm.json quantized
env/bin/python transport.py natural ./acoustic linear.json linear --automatic exchange.jsonl
env/bin/python transport.py natural ./acoustic tail.json tail
for rate in 8000 16000 24000 44100 48000; do
  env/bin/python transport.py natural ./acoustic "converted-$rate.json" apple \
    --capture captures --rate "$rate"
done
env/bin/python transport.py natural ./acoustic phone.json apple \
  --capture captures --rate 8000 --telephone
```

The linear input simulates both conversions with interpolation per
20 ms packet. The tail path instead reduces each PCM16 triplet the way
the personal Gemini speech check does. The Apple inputs replace the
first conversion with the actual captured packets, then use the same
triplet reduction. A socket carrying 24 kHz PCM cannot identify the
original microphone rate. Only use the telephone profile for a source
known to have been narrowband. A provider still has its own endpointing.

`edges` describes a detector starting cold. `streamEdges` in the timed
subset includes the same 20 ms initial silence used by the paced worker.
The preamble is excluded from all reported timestamps. Compare first
close, late reopenings and complete single captures separately. Each
paired negative has the same background and gain as its positive before
conversion. The reported SNR after conversion can change.

For a paced comparison, load the exported source tap sizes alongside
their exact bytes. Wait for the full tap before releasing any detector
frames it contains. The decoder only sees audio from confirmed wire
packets. No further resampling of the microphone to 24 kHz occurs in
the timed interval. The Apple converter ran offline. Actual converter
CPU time, hardware and network are outside the clock.

```sh
for rate in 8000 16000; do
  PYTHONPATH=decoder env/bin/python turn_exchange.py natural ./acoustic ./turn_exchange \
    ./native-speaker "$name" --capture captures --rate "$rate" > "$rate.jsonl"
  env/bin/python timing_check.py natural captures "$rate" ./acoustic "$rate.jsonl"
done
PYTHONPATH=decoder env/bin/python turn_exchange.py natural ./acoustic ./turn_exchange \
  ./native-speaker "$name" --capture captures --rate 48000 \
  --include-automatic --done-delay-ms 80 220 > crossover.jsonl
env/bin/python timing_check.py natural captures 48000 ./acoustic crossover.jsonl --delays 80 220
env/bin/python test_transport.py
```

Use the same detector binary for measurement and verification. The
three-way comparison rotates all six orders. Keep the line order
across resumed files. Supply the result files in that order to
`timing_check.py`. The checker independently replays the acoustic
edges and verifies each tap, wire prefix, decoder input, final
packet count, eligibility, command class against the transcript, and the
first-word render blocks. The short negative controls alter packet and
reply records to check that this verification catches corrupt evidence. Report
response timing over valid replies separately from the number of
successes across all attempts.

### Gain changes during capture

Hold the original Apple export and detector binary fixed. Make the
`converted-$rate.json` baselines above first. Choose a fresh directory
per input rate.

```sh
for rate in 48000 8000; do
  env/bin/python gain.py natural captures "$rate" "converted-$rate.json" \
    "$PWD/acoustic" "levels-$rate"
done
```

The original signal, four fixed levels and four ramps use the existing
16 kHz samples after the Host reduction. The two adaptive conditions use
the previous 20 ms packet to adjust the next one. In `shared`, the paired
control receives the foreground mix’s gains. In `independent`, each
recording supplies its own level history. These are digital perturbations.
They cannot establish how a particular phone or headset controls gain.

Each condition saves per-case outcomes and the complete gain trajectory
as little-endian 64-bit dB values, one per 320 samples in manifest order.
A lower total miss count can coexist with newly missed sentences. Check
`newMiss`, `later`, `lost` and `newFalse` alongside the totals. Use
`--modes original rise1000 shared` to select a smaller experiment.

### A 24 kHz wire with no earlier 16 kHz conversion

The Apple conversion study starts with 16 kHz fixtures. This companion
study keeps the original 22.05 kHz synthesis callbacks, decodes the nine
pinned CC0 interference recordings directly to 24 kHz and adds a separate
broadband gust. Save each MP3 as `<manifest key>.mp3`, such as `cooling.mp3`. Find the
source links, authors and SHA-256 digests in `recordings.json`. Install ffmpeg and the basic lab
requirements above. If the original MP3 files are already in `sources`,
omit `--fetch` for a completely offline run. With that flag the command
downloads only missing source files. It checks the digest of every file.

```sh
env/bin/python wire_sweep.py generate sources direct --fetch --keep-wire
env/bin/python wire_sweep.py verify direct
env/bin/python score.py direct "$PWD/acoustic" candidate
env/bin/python parity.py direct candidate "$PWD/native-replay"
```

Choose a nonexistent output directory. The 12 requests cover Norwegian, English and
both languages in a single utterance. Two speaking rates and pitch settings
give 24 readings. Each reading has one clean version and ten interference
tracks at 20, 15, 10, 5 and 0 dB. A background-only control uses the same
gain, position and noise. This gives 1,224 pairs. Positions, speakers and
noise sources repeat across levels.

The wire contains mono signed little-endian PCM16. The first command retains
`direct/wire.pcm`. Omit `--keep-wire` to save about 580 MB. In that case
verification can only compare the saved wire digest from generation. The ordinary `audio.f32`
uses the Host detector’s 24 to 16 kHz reduction. The byte offsets for
these two files are `wireOffset` and `offset` respectively. Start and end
labels use the 16 kHz detector clock. The level sweep is calibrated on
the quantized wire. Each case records `wireSnr` and `detectorSnr` because
the reduction can change the ratio. Use the wire-specific `audit.json`
for this group. The ordinary synthetic level check assumes calibration
on the detector input instead.

With the pinned speech library, seed 1937741 and the original recordings,
the reference wire digest is
`2612cc6d07c7483bf093c73897bd8322e81ea691ab97bd108d67d08ba2b16815`.
The reference in `wire_sweep.json` was generated with FFmpeg
6.1.1-3ubuntu5. It pins the decoded background digests, the original
wire, the reduced input and the complete case manifest, including the
speech labels and byte offsets. The manifest contains floating-point
levels, so numerical library changes can also affect its digest. Both
detectors read the same reduced input. Agreement alone cannot validate
the reduction, network packet handling or a physical microphone.

### Additional recorded vehicle transfer group

This group uses 48 further [FLEURS recordings](https://huggingface.co/datasets/google/fleurs)
from Google under CC BY 4.0, selected from the training archive used
for the continuous drives. Run the earlier `speech`, `independent` and
`drives` source steps first. The transfer manifest excludes their prompts.
Each language and corpus label contributes four recordings from each
of the three duration groups, 3–6, 6–9 and 9–12 seconds. The groups
describe recordings. The number of distinct speakers is unknown.

The additional CC0 recordings are [Audy_Leonard’s car fan](https://freesound.org/people/Audy_Leonard/sounds/431817/),
[DanielHren’s rain on the windscreen](https://freesound.org/people/DanielHren/sounds/750219/)
and [a second open-window drive by felix.blume](https://freesound.org/people/felix.blume/sounds/685078/).
Together the previews contain 280 seconds before repeated sampling.
Use the same trimming and pairing as in the other recorded speech groups.

```sh
env/bin/python recordings.py sources transfer
env/bin/python human.py transfer sources/transfer.json --seed 852611 \
  --recording cooling sources/cooling.wav --recording windscreen sources/windscreen.wav \
  --recording secondwindow sources/secondwindow.wav
env/bin/python neural.py transfer
env/bin/python score.py transfer ./acoustic recorded
env/bin/python parity.py transfer recorded ./native-replay
env/bin/python claims.py transfer recorded
```

The portable neural model is a separate comparison. Each mix and
control uses the same underlying recording. Count the 768 pairs and
the duration of distinct recordings separately. Never distribute the
input speech as part of a report.

### New weather and competing speech

Run the preceding source steps through `transfer` first. Keep the two
training archives and manifest files in the original private source folder.
These selections reuse those archives and require no new downloads.
The clips come from Google's [FLEURS](https://huggingface.co/datasets/google/fleurs)
under CC BY 4.0. The competition mixes also use the original ambient sources
`cooling`, `wipers` and `underpass` credited in `recordings.json`.

```sh
env/bin/python recordings.py sources gust --offline
env/bin/python recordings.py sources correction --offline
env/bin/python gust_mix.py gust sources/gust.json
env/bin/python correction_mix.py competing sources/correction.json sources/transfer.json sources
for group in gust competing; do
  env/bin/python score.py "$group" ./acoustic acoustic
  env/bin/python parity.py "$group" acoustic ./native-replay
done
```

The first group excludes all preceding prompt IDs. It adds 48 recordings
and 432 matched pairs, with new wind from 20 to 0 dB plus sharp rain and a
mixed cabin at 10 and 0 dB. Its SHA-256 for `audio.f32` on the reference VM
is `da165196325e50a59cacd717d9b7dcfd78268dc4921a2177b642daa25649cb4b`.

The second group excludes every earlier ID, including the first group.
It has 48 new foreground recordings and 768 matched pairs. Four clips per
language and corpus sex label come from each duration interval, 3–7, 7–9
and 9–12 seconds. Unique speakers are unknown. For each foreground clip,
combine a clean control with wind, a fan, wipers, an underpass and a
background programme made from two recordings in the other language.
Use 20, 10 and 0 dB for each interference source. Both members of a pair
receive the same audio bed, gain, start and duration. The reference
`audio.f32` SHA-256 is
`85c4dd9b2f6e23636fd67da954abedf19015f6b82c863b1379f8b7bbc8802f47`.
Analyze competing speech separately. It may be real speech with no command
from the intended person.

These commands score unconverted cold inputs. For a microphone comparison,
export the same rows with the manual converter using `--all-scenes`.
Preserve the original row order and source offsets. A timed replay can
include one 20 ms silent preamble. When comparing the two paths, disclose
the preamble and subtract it from measured event times. Never publish
these audio files in a lab report.

### Recorded speech, longer echoes and route changes

Reuse the 48 clean foreground clips in `competing`. This experiment gives
each driver a different recorded voice in the other language as the
speaker reference. A repeated voice track has a short pause and tapered
joins. The optional echo gate receives the same reference for each
matched pair. Under `drop`, the simulated feed loses half a second of
reference while the speaker continues to play.

```sh
for path in short long motion clock switch drop clipped two; do
    group="recorded-echo-$path"
    env/bin/python echo_routes.py competing "$group" "$path"
    env/bin/python score.py "$group" ./acoustic raw
    env/bin/python parity.py "$group" raw ./native-replay
done
```

Budget about 4.1 GB for the eight interleaved PCM files. Each path has
192 pairs at 20, 10, 0 and −5 dB. The ratio compares foreground speech
to the combined echo and road noise over the labelled speech interval.
The ordinary delay lies between 56 and 164 ms. Long delay lies between
224 and 296 ms. The other paths introduce movement, a 120 ppm clock
difference, an output switch, missing reference, saturation or a second
arrival. Preserve recording identity when comparing the same prompt over
different levels or paths. Record missed, delayed and split utterances
as well as the number and duration of control triggers. An opening at the
same instant as an opening in its no-driver control is ambiguous. This
tests the synchronized reference input offline. It cannot certify speaker
isolation on a running phone.

## Time the paired Host and concurrent player

The paired test adds two real WebSocket connections to the controlled
English trial. A temporary Host in a network-isolated container talks to
an in-process test phone and a local Realtime peer. The peer supplies the
acoustic edges and local recognition and synthesis results. It never
contacts a voice provider. The Swift player pulls 10 ms blocks while
the reply is arriving. This tests response timing with controlled
provider behaviour. It does not measure an online service, a mobile
network, physical output or recognition accuracy on spontaneous speech.

Use only the synthetic `natural` input. Use a fresh private folder on the
build VM. Prepare the decoder, 48 kHz microphone exports, automatic stream,
80 ms Done exports, acoustic example, and Swift `socket-clock` worker as
described above and in the iOS manual lab. Use a matched Host and shim
built through Buildbox, with no installation or service start. Run from
`server-rs/` through the workstation wrapper and copy the two VM binaries
from the same output directory before dropping the workspace.

```sh
BUILDBOX_SEED=0 buildbox-cargo . build --locked -p clarp-host -p clarp-shim --bins
# Copy target/debug/clarp-host and target/debug/clarp-shim into bin on the VM.
# Copy tools/tests/{audio_central_loopback,oracle_live_loopback}.py into peers.
BUILDBOX_SEED=0 buildbox-cargo drop .
```

The sealed worker accepts the two paths and a local Docker image containing
Python 3 with a compatible Linux runtime. The image must already exist.
The fixture starts a new Host with synthetic keys and a temporary directory
for **each** trial. It rejects an unexpected network interface. Do not
mount any production data, personal home directory or service socket inside
the container. Use a non-root VM account and keep `socket_host.py` beside
the executable `socket-worker`. Run the coordinator on that same VM.

```sh
set -eu
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 PYTHONPATH=decoder
image=mcr.microsoft.com/playwright:v1.65.1-noble
env/bin/python -m unittest test_transport test_socket_clock
env/bin/python socket_trial.py natural captures "$PWD/acoustic" "$PWD/socket-worker" \
  bin/clarp-host peers "$image" "$PWD/socket-clock" "$name" > paired.jsonl
env/bin/python socket_metrics.py natural captures "$PWD/acoustic" paired.jsonl
```

Use the four-arm experiment to separate input and output. The speech end
is either automatic or a scripted Done 80 ms after the labelled end.
Reply packets are 40 ms of audio, either sent as quickly as the Host
can pass them or sent once every 40 ms. There are 256 trials, in four
balanced orders over the same 64 inputs. All deadlines and response
clocks include the simulated reaction time. Pairing time appears separately
as `setupMs`. No clock is derived from the paired command's transcript.

For the six-arm automatic comparison make three native exports in
`rates/10`, `rates/20` and `rates/40`. Each folder contains
`48000.jsonl` and `48000.pcm`. Feed the same 624 source rows to the iOS
manual converter. The lab rejects different PCM across packet cadences.

```sh
env/bin/python socket_trial.py natural rates "$PWD/acoustic" "$PWD/socket-worker" \
  bin/clarp-host peers "$image" "$PWD/socket-clock" "$name" --tap-sweep > taps.jsonl
env/bin/python socket_metrics.py natural rates "$PWD/acoustic" taps.jsonl --tap-sweep
```

This second schedule crosses 10, 20 and 40 ms input taps with the same
two output cadences. It rotates the six positions and their preceding
treatments every six inputs. A real audio engine may deliver different
buffer sizes than requested. Label results as nominal input tap timing.

### Exercise the two personal voice protocols

The control command opens a fresh test Host for each of five directed
checks. They cover Gemini generation and turn completion, a mid-reply
interruption, idle microphone input and the OpenAI opt-in. The same
local peers run the four-arm timing comparison. Run these on the
isolated VM with the binaries, helper files and image prepared above.

```sh
env/bin/python socket_controls.py bin/clarp-host peers "$image"
env/bin/python socket_trial.py natural captures "$PWD/acoustic" "$PWD/socket-worker" \
  bin/clarp-host peers "$image" "$PWD/socket-clock" "$name" --provider-sweep > profiles.jsonl
env/bin/python socket_metrics.py natural captures "$PWD/acoustic" profiles.jsonl --provider-sweep
```

The Host must confirm `gemini-4-live` or `gpt-realtime-2.1` on the phone
and configure the corresponding local peer. Both receive identical
40 ms microphone packets. For this comparison only automatic endpoints
are used, with both reply cadences. The Gemini peer supplies the
transcript and audio after its local end decision. The OpenAI peer also
checks the Host's item binding. These procedures measure the local
protocol handling and scheduling. They give no estimate of relative
model speed. Use one study flag at a time.

### Norwegian, English and mixed-language sockets

Use the same private VM directory as above. Keep the local multilingual
decoder in `stt` and its preinstalled model under `asr`. With the original
automatic 48 kHz capture, the worker takes 192 positive timing clips in
seeded order. Each clip uses the same automatic acoustic boundary on
both paths. The order alternates within the input language. The
recognizer starts after an eligible close, with up to one second of
pre-roll and the entire measured ending. The same rule-based response
uses Norwegian synthesis when the recognizer detects Norwegian (`no`)
and English otherwise. Both replies are sent in 40 ms intervals.

```sh
HF_HUB_OFFLINE=1 env/bin/python socket_languages.py run natural captures "$PWD/acoustic" \
    "$PWD/socket-worker" bin/clarp-host peers "$image" "$PWD/socket-clock" stt/bin/python > languages.jsonl
env/bin/python socket_languages.py audit natural captures "$PWD/acoustic" languages.jsonl
```

The pilot covers nine clips, or `--limit 18` individual attempts. Use
`--offset 18` for the rest after checking that complete prefix. Audit
only whole pairs in order. This run measures end-of-utterance recognition
and local protocol time. The English streaming experiment uses a
different decoder that can begin processing earlier. Both mixed prompts
are outside the response rules' command set. Use the exact-text and
timing results for these prompts. The `supported` field marks each group
that has defined command classes.

### Resume and check a paired measurement

The coordinator's `--offset` and `--limit` count individual trials, including
their position in the playback order. For a resume, verify that completed
JSON lines have consecutive `attempt` values beginning at zero. Start the
next file at the first incomplete attempt. Pass completed files to the
scorer in that order. Its optional `--limit` must cover a whole number of
four- or six-arm groups. For example the first 12 tap trials cover two
complete examples. Avoid appending a partial line from an interrupted
worker.

The scorer independently checks delivery on the original tap schedule,
every acoustic input boundary, the exact decoder input digest, response
eligibility, command class, first-word markers and the 240 ms pre-roll.
It also checks that elapsed time covers every remaining 10 ms pull after
each packet receipt, both word markers and all reported late quanta.
For example, a trace cannot finish 280 ms of playback just 80 ms after
rendering its first sample, even if every word marker is plausible.
An initial full packet of digital silence can be omitted by the Host.
Such a packet still costs time at the original send cadence. The test
checks all subsequent samples after conversion, after the two sockets
and after Swift rendering. Any changed or missing nonzero PCM invalidates
the timing run. Include missed turns and requests for repetition in the
denominator. Only timed matching replies whose first word finishes strictly
before 700 ms count as successful.

### Reconstruct the returned audio

Keep a separate JSONL file for each uninterrupted invocation, including
the pilot and every resume. Use the same synthesis library, voice data,
numerical packages and local fixture configuration. After checking the
combined experiment with the appropriate socket scorer, run the sample
audit in a fresh process for **each** file. Do not concatenate the files
for this check. The speech synthesizer retains state across calls and
restarts from its warmup after a resume.

```sh
env/bin/python -m unittest test_acoustic_audits
env/bin/python check_reply_pcm.py pilot.jsonl
env/bin/python check_reply_pcm.py resumed.jsonl
```

The audit regenerates samples using the saved reply text. It checks
the clock, source and received PCM lengths and SHA-256 digests, the
leading silent packet if omitted and both first-word boundaries.
The `providerVerified` total counts only replies with independent source
fields. It reports replies containing recognized words separately from
all timed responses. A punctuation-only input can elicit an audible retry prompt.

For an old recording made before the worker saved the provider fields,
pass `--allow-receiver-only` to both `socket_metrics.py` and
`check_reply_pcm.py`. This permits timed records with all four provider
fields absent. They count as `receiverOnly`. Partly missing receipts still
fail. The regenerated bytes can establish what reached the player in those
older records, with no separate source hash to verify.

To inspect one timed response, add `--attempt N --export reply.pcm` to
its invocation. Use the original zero-based `attempt` from the file and
a fresh path. Only the verified received waveform is written, in mono
signed little-endian PCM16 at 24 kHz. It describes the samples reaching
the player. A playback gap needs the separate packet and renderer logs.
