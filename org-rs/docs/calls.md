# Calls between members

Two members in a direct message can call each other, with sound alone or with video, and have the call
written down if both agree. [The specification](../../contract/org/SPEC.md#calls) says how a call goes.
This page is for whoever runs the organization.

Calls need two more servers beside `pod-org-host`, and one more to make text of speech:

- **The media server** passes sound and pictures on between the two. It is [LiveKit](https://docs.livekit.io), on your own machine. It keeps nothing, and opens no call that `pod-org-host` has not opened.
- **The transcriber**, `pod-org-scribe`, comes into a call only while both people agree. Afterwards it has what they said made into text.
- **The speech engine** makes the text. It is [whisper.cpp](https://github.com/ggml-org/whisper.cpp), on your own machine, unless you name another.

Without them `pod-org-host` works as before, and no app shows a call button.

## Start

The [second compose file](../deploy/docker-compose.calls.yml) adds all of them to the [first one](container.md). It needs two settings, in the environment or in a file `.env` beside it:

```bash
cd org-rs/deploy
cat > .env <<'END'
POD_ORG_CALLS_URL=wss://calls.example.test
POD_ORG_CALLS_IP=192.0.2.10
END
docker compose -f docker-compose.yml -f docker-compose.calls.yml up -d --build
```

- `POD_ORG_CALLS_URL` is where apps reach the media server. Put it behind the same HTTPS proxy as `pod-org-host`: it listens at `127.0.0.1:7880`, and the proxy has to let WebSockets through. Apps need only what begins with `/rtc`.
- `POD_ORG_CALLS_IP` is the address, not the name, at which phones reach this machine. If everybody is in one private network, it is the address there.

Open these ports to whoever calls. Sound and pictures do not go through the proxy.

| Port | For |
| --- | --- |
| 7882 UDP | Sound and pictures, for most people |
| 7881 TCP | The same, where a network lets no UDP through |
| 3478 UDP | A relay, and the place where phones learn their own address |

An app that is open rings by itself. For a phone whose app is closed to ring as well, set [`POD_ORG_PUSH`](container.md#notifications-on-phones) in the same file:

```bash
POD_ORG_PUSH={"url":"https://push.example.test"}
```

The two servers know each other by keys that are made at the first start and stay in volumes of their own. The transcriber has another one, which opens no call.

Leave the media server in the one network that the compose file gives it. With two it may expect phones at the wrong one, and it is chance at each start.

## See whether it works

```bash
docker exec pod-org-host pod-org-host doctor calls
docker compose -f docker-compose.yml -f docker-compose.calls.yml exec scribe pod-org-scribe doctor
```

The first looks at the settings, opens a room at the media server, tries whether two people get in and a stranger does not, and waits for word from it. The second lets two who are no persons hear each other, over UDP and over TCP, and asks the speech engine something. Both print JSON with every part, and end with 1 if one is not in order.

The second runs beside the servers. That a phone gets through from outside, only a call from outside shows.

`sound_over_tls` is in order only with the relay of the next section. Without it, everything else may still be.

## Networks that let only the web through

In some of them neither UDP nor port 7881 works. For those the media server has a relay that looks like an ordinary web page. It needs a name and a certificate of its own, and port 443 at that name:

```bash
POD_ORG_CALLS_TURN_NAME=turn.example.test
POD_ORG_CALLS_TURN_TLS_PORT=5349
POD_ORG_CALLS_TURN_CERTS=/etc/ssl/turn.example.test
POD_ORG_CALLS_TURN_LISTEN=192.0.2.11:443
```

The directory holds `fullchain.pem` and `privkey.pem`. Apps always ask at port 443, so the relay needs an address of its own there. Or leave `POD_ORG_CALLS_TURN_LISTEN` out, and have your proxy hand connections for that name on to `127.0.0.1:5349` without opening them.

## All settings

| Variable | Default | Meaning |
| --- | --- | --- |
| `POD_ORG_CALLS_URL` | none | Where apps reach the media server |
| `POD_ORG_CALLS_IP` | none | The address at which phones reach this machine. `none` where the media server is somewhere else |
| `POD_ORG_CALLS_PORT` | `7880` | The port on this machine for the proxy |
| `POD_ORG_CALLS_TURN_NAME`, `_TLS_PORT`, `_CERTS`, `_LISTEN` | no relay over TLS | See above |
| `POD_ORG_CALLS_KEY`, `POD_ORG_CALLS_SECRET` | made at the first start | The key of the media server |
| `POD_ORG_CALLS_LIVEKIT` | `1` | `0` starts no media server here |
| `POD_ORG_CALLS_API_URL` | `http://livekit:7880` | Where `pod-org-host` reaches it |
| `POD_ORG_SCRIBE_MEDIA_URL` | `ws://livekit:7880` | Where the transcriber reaches it. Empty: where apps do |
| `POD_ORG_CALLS_LOG` | `warn` | How much the media server writes into its log |
| `POD_ORG_STT_URL` | `http://stt:8080` | The speech engine. Empty: no call becomes text |
| `POD_ORG_STT_MODEL` | `small-q5_1` | Its model. See [Which model](#which-model) |
| `POD_ORG_STT_MODEL_FROM` | the makers of the engine | The address of the file, for a model that they do not have |
| `POD_ORG_STT_LOCALITY` | `local` | `hosted` if somebody else runs it |
| `POD_ORG_STT_KEY` | none | What it wants to know the transcriber by |
| `POD_ORG_STT_AT_ONCE` | `1` | How many pieces of speech it gets at a time. More only for one that does several side by side |
| `POD_ORG_CALLS_STT` | `1` | `0` where the engine is somewhere else |
| `POD_ORG_CALLS_STT_THREADS` | `4` | How many processors it uses |
| `POD_ORG_CALLS_STT_LANGUAGE` | `auto` | What everybody speaks, as `no`. `auto` finds it out for every piece of speech |

Without the compose file, `pod-org-host` itself reads these. It does not start with a value that it cannot use, and says what is wrong with it.

| Variable | Meaning |
| --- | --- |
| `POD_ORG_CALLS` | `{"provider":"livekit","url":"wss://calls.example.test","api_url":"http://127.0.0.1:7880","key_file":"/keys/media","scribe_key_file":"/keys/scribe"}`. `key_file` has one line `name: secret`, as the media server reads it. Both files are for the server alone (mode 0600) |
| `POD_ORG_CALLS_AUDIO` | Where recordings are kept until they are text. `calls` in the data directory, if it is not set |
| `POD_ORG_STT_URL`, `POD_ORG_STT_MODEL`, `POD_ORG_STT_LOCALITY` | The speech engine |

The media server has to send its webhooks to `/v1/calls/webhook` of `pod-org-host`, signed with the same key, and must not open rooms by itself (`room.auto_create: false`). If it knows the address at which phones reach it, set `rtc.use_ice_lite: true` as well, as the compose file does. Without it, somebody behind a router hears the other one up to a second later.

## LiveKit Cloud

The same with a media server that LiveKit runs. Sound and pictures then go through its machines.

```bash
POD_ORG_CALLS_LIVEKIT=0
POD_ORG_CALLS_IP=none
POD_ORG_CALLS_URL=wss://example.livekit.cloud
POD_ORG_CALLS_API_URL=https://example.livekit.cloud
POD_ORG_CALLS_KEY=...
POD_ORG_CALLS_SECRET=...
POD_ORG_SCRIBE_MEDIA_URL=
```

In the settings of the project, name `https://<your organization>/v1/calls/webhook` as a webhook with that key, and turn off that rooms are made when somebody joins. Then ask both doctors.

## The transcriber

A call becomes text only if both people have said yes, and both see it all the while. Joining is that yes: an app says so above the button, and so does the page of an invitation. Everybody can take it back for themselves. An administrator can forbid it with [`call_transcription`](../../contract/org/SPEC.md#consent-to-transcription) in the policy, and nobody can turn it on for others.

**What is kept.** During the call each person is recorded on their own, under `/audio` in the volume `pod_org_calls_audio`. What the engine has said of it so far lies beside it, so that nothing is asked twice after a restart. When the text is written all of that is deleted. If the engine does not answer it is asked again for a day, and then the recording is deleted without a text. The transcript belongs to the direct message, and administrators cannot read it.

**The engine.** Any server with `POST /v1/audio/transcriptions` will do that takes a WAV file and answers `verbose_json` with segments. The transcriber cuts out the pauses beforehand, for these models make up words where nobody speaks. If you name another, say honestly with `POD_ORG_STT_LOCALITY` whether it is yours: people are told, and a policy may allow only `local` ones. What they agree to when they join leaves it to you which engine it is, so a change asks nobody again. No other engine is ever asked in place of one that fails.

**Without transcripts.** Leave `POD_ORG_STT_URL` empty, and start only the two that calls need:

```bash
docker compose -f docker-compose.yml -f docker-compose.calls.yml up -d --build pod-org-host livekit
```

### Which model

A larger model gets more words right and takes longer. Any [model of whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp/tree/main) can be named without `ggml-` and `.bin`, as `base-q5_1` or `large-v3-turbo-q5_0`. It is fetched once, at the first start.

`small-q5_1` is good at English. In [twenty simulated calls](#try-every-way-that-a-call-can-go) it got 3 words of 100 wrong. It is poor at smaller languages: of Norwegian it got 25 of 100 wrong, though it was told the language, and without that it takes some lines for Swedish or German. For such a language name a model that was made for it, where it is, and what everybody speaks. This one is from the National Library of Norway, under the Apache licence, and got 7 or 8 of 100 wrong in twenty calls:

```bash
POD_ORG_STT_MODEL=nb-small-q5_0
POD_ORG_STT_MODEL_FROM=https://huggingface.co/NbAiLab/nb-whisper-small/resolve/e9bb5cb83cb74c96239fd506163aa97cff2fce4c/ggml-model-q5_0.bin
POD_ORG_CALLS_STT_LANGUAGE=no
```

Never leave out the language with a model like this. Left to find it out by itself, this one took Norwegian for English, and wrote down a translation. Where people speak several languages in their calls, take a large model of whisper.cpp and leave the language at `auto`.

The engine takes as long for a single word as for half a minute, and longer with `auto`, because it looks for the language first. On four processors `small-q5_1` takes about 13 seconds for everything that somebody says between two pauses, or 9 if it is told the language, and a large model a minute or more. In a lively talk that adds up to three or four times the length of the call. For a large one, run an engine on a machine with a graphics card and name it with `POD_ORG_STT_URL`. Nobody has to wait for the text: people see that it is being made, and find it when it is done. If several calls end at the same time they take turns, five minutes each, so that a short one is soon done and a long one does not hold up the others.

### What it says to the organization server

It has a credential of its own (`scribe_key_file`), sends it as a Bearer token, and asks for everything itself. All times are those of the server's clock, in milliseconds.

| Request | Meaning |
| --- | --- |
| `POST /v1/scribe/jobs` `{"wait_ms"}` | The next thing to do, or `{"job":null}` when there was nothing for so long. A job has `call_id`, `run`, `phase` (`capture`, `transcribe`), `now`, `lease_ms`, `speakers`, `windows`, and `join` or `engine` |
| `.../jobs/:call_id/heartbeat` `{"run","beat","ready","revision","wait_ms"}` | It is still there, and hears both (`ready`). `beat` grows with each, so that one that is overtaken on the way does not count any more. The answer has `recording`, `windows`, `revision` and `go_on`, and comes after a quarter of `lease_ms` at the latest. It records only while the answer says so, and for no longer than `lease_ms` after it last asked |
| `.../jobs/:call_id/captured` `{"run"}` | All that it recorded is on disk |
| `.../jobs/:call_id/transcript` `{"run","segments","lost","away"}` | What was said, the times that should have been recorded and of which it has nothing it can read, and the times in which nothing came from a `speaker` who was not muted. Nothing from outside the `windows` is taken |
| `.../jobs/:call_id/failed` `{"run","reason"}` | There is no text now: `engine_unreachable`, `engine_refused` or `recording_lost` |
| `POST /v1/scribe/doctor` `{}` | Two ways into a room that is no call, and the engine |

`409 job_lost` means that another run has the job, or nobody any more. If a run says nothing for the time of its lease, the next one takes over with all that the first one recorded, and the transcript says what is missing between them. The same happens to every call that is recorded at that moment if the library for calls hangs, for the transcriber then ends itself and Docker starts it again.

## Try every way that a call can go

```bash
python3 org-rs/scribe/sim/calls_pair.py --build
```

This starts organizations of its own in containers, with the servers of this page and four people who are no persons. They call each other, are cut off, change networks, agree and disagree, and one of them tries to get into a call of others. Nothing in it is reachable from outside, and nothing of it is left afterwards. `report.json` says of every scenario what was expected and what happened. It needs Docker with Compose and Buildx, Python 3 and `openssl`.

A stand-in takes the place of the speech engine, so that every word can be compared. `--models DIR` uses the real one, with `ggml-small-q5_1.bin` from that directory or the one that `--model NAME` names, and the report says how many words it got wrong. With `--language no` they speak Norwegian.

One call says little about an engine. `--models DIR --only english_talks`, or `--language no --only norwegian_talks`, has them call each other twenty times, about something else each time, and counts the wrong words of all calls together. It takes up to an hour. [Make the sound of these talks](../../contract/org/fixtures/calls-v1/speech/README.md#twenty-talks) beforehand.
