# Calls between members

Two members in a direct message can call each other, with sound alone or with video, and have the call
recorded if both agree. [The specification](../../contract/org/SPEC.md#calls) says how a call goes.
This page is for whoever runs the organization.

Calls need two more servers beside `pod-org-host`:

- **The media server** passes sound and pictures on between the two. It is [LiveKit](https://docs.livekit.io), on your own machine. It keeps nothing, and opens no call that `pod-org-host` has not opened.
- **The recorder**, `pod-org-scribe`, comes into a call only while both people agree, and records what they say. Both can play that for 7 days.

None of them makes text of what was said, so you need no speech engine and no account with anybody. Whoever was in a call can have that done themselves, and add the text to it.

Without these servers `pod-org-host` works as before, and no app shows a call button.

## Start

The [second compose file](../deploy/docker-compose.calls.yml) adds both of them to the [first one](container.md). It needs two settings, in the environment or in a file `.env` beside it:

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

If 3478 stays shut, set `POD_ORG_CALLS_RELAY=false`. Calls then go over the other two alone.

An app that is open rings by itself. For a phone whose app is closed to ring as well, set [`POD_ORG_PUSH`](container.md#notifications-on-phones) in the same file:

```bash
POD_ORG_PUSH={"url":"https://push.example.test"}
```

`pod-org-host` and the media server know each other by a key that is made at the first start and stays in a volume of its own. The recorder has another one, which opens no call.

Leave the media server in the one network that the compose file gives it. With two it may expect phones at the wrong one, and it is chance at each start.

## See whether it works

```bash
docker exec pod-org-host pod-org-host doctor calls
docker compose -f docker-compose.yml -f docker-compose.calls.yml exec scribe pod-org-scribe doctor
```

The first looks at the settings, opens a room at the media server, tries whether two people get in and a stranger does not, and waits for word from it. It also says how much of the disk is free for recordings (`free_bytes`), and how much of that stays free (`stays_free_bytes`). The second writes something into the directory of the recordings, and lets two who are no persons hear each other, over UDP and over TCP. Both print JSON with every part, and end with 1 if one is not in order.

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
| `POD_ORG_CALLS_RELAY` | `true` | `false` turns off the relay, also the one over TLS |
| `POD_ORG_CALLS_TURN_NAME`, `_TLS_PORT`, `_CERTS`, `_LISTEN` | no relay over TLS | See above |
| `POD_ORG_CALLS_KEY`, `POD_ORG_CALLS_SECRET` | made at the first start | The key of the media server |
| `POD_ORG_CALLS_LIVEKIT` | `1` | `0` starts no media server here |
| `POD_ORG_CALLS_API_URL` | `http://livekit:7880` | Where `pod-org-host` reaches it |
| `POD_ORG_SCRIBE_MEDIA_URL` | `ws://livekit:7880` | Where the recorder reaches it. Empty: where apps do |
| `POD_ORG_CALLS_LOG` | `warn` | How much the media server writes into its log |

Without the compose file, `pod-org-host` itself reads these. It does not start with a value that it cannot use, and says what is wrong with it.

| Variable | Meaning |
| --- | --- |
| `POD_ORG_CALLS` | `{"provider":"livekit","url":"wss://calls.example.test","api_url":"http://127.0.0.1:7880","key_file":"/keys/media","scribe_key_file":"/keys/scribe"}`. `key_file` has one line `name: secret`, as the media server reads it. Both files are for the server alone (mode 0600). Without `scribe_key_file` no call is recorded |
| `POD_ORG_CALLS_AUDIO` | Where recordings are kept. The recorder has the same directory. `calls` in the data directory, if it is not set |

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

## The recorder

A call is recorded only if both people have said yes, and both see it all the while. Joining is that yes: an app says so above the button, and so does the page of an invitation. Everybody can take it back for themselves. An administrator can forbid it with [`call_transcription`](../../contract/org/SPEC.md#consent-to-being-recorded) in the policy, and nobody can turn it on for others.

**What is kept.** During the call each person is recorded on their own, in the volume `pod_org_calls_audio`. Afterwards the recorder makes three files of that, the call as a whole and each of the two alone, and deletes the parts. Both people can play and download them, and so can the agents they allow. Nobody else can, an administrator neither. The files are deleted 7 days after the call, or earlier by one of the two. They lie there as they are, so whoever runs the machine could read them. Leave the volume out of your backups, for what is in a backup stays longer than people were told.

**The text** is for the two of them to add, or for an agent of theirs, made by whatever they choose. It stays when the recording goes. It belongs to the direct message, and administrators cannot read it.

**Room on the disk.** An hour of a call takes about 200 MB until it is deleted. So with an hour of calls every day there are about 1.5 GB at any time. Recordings leave as much of the disk free as [files that members send](container.md), for the database may be on the same one. Where less is free, calls go on without a recording, and both people see that. It begins again when there is room. What was recorded by then is put together as long as a quarter of that stays free all the same. Otherwise it waits, and nobody can play it until there is room. Administrators [are told](../../contract/org/SPEC.md#what-needs-an-administrator) well before that.

**Without recordings.** Set `call_transcription` to `off` in the policy. Nobody is asked any more then, and you need to start only the two others:

```bash
docker compose -f docker-compose.yml -f docker-compose.calls.yml up -d --build pod-org-host livekit
```

### What it says to the organization server

It has a credential of its own (`scribe_key_file`), sends it as a Bearer token, and asks for everything itself. All times are those of the server's clock, in milliseconds.

| Request | Meaning |
| --- | --- |
| `POST /v1/scribe/jobs` `{"wait_ms","fault"}` | The next thing to do, or `{"job":null}` when there was nothing for so long. `fault` says why it cannot write anything down, `no_room` or `failed`. Calls are then not recorded until it asks without one. A job has `call_id`, `run`, `phase`, `now`, `lease_ms`, `speakers`, `windows`, `join` and `span`. In the phase `capture` it goes into the call by `join` and records. In the phase `assemble` the call is over, and it makes the files of it, each as long as `span` |
| `.../jobs/:call_id/heartbeat` `{"run","beat","ready","revision","wait_ms"}` | It is still there, and hears both (`ready`). `beat` grows with each, so that one that is overtaken on the way does not count any more. The answer has `recording`, `windows`, `revision` and `go_on`, and comes after a quarter of `lease_ms` at the latest. It records only while the answer says so, and for no longer than `lease_ms` after it last asked |
| `.../jobs/:call_id/captured` `{"run"}` | All that it recorded is on disk |
| `.../jobs/:call_id/recorded` `{"run","saved","lost","away"}` | The files are in the directory of the call, `call.flac` and one for each `speaker`, or nothing could be saved. `lost` are the times that should have been recorded and of which it has nothing it can read, and `away` the times in which nothing came from a `speaker` who was not muted. Only what is within the `windows` counts. `409 recording_not_there` means that the server does not find the files: both have to have the same directory |
| `POST /v1/scribe/doctor` `{}` | Two ways into a room that is no call |

`409 job_lost` means that another run has the job, or nobody any more. If a run says nothing for the time of its lease, the next one takes over with all that the first one recorded, and the recording says what is missing between them. The same happens to every call that is recorded at that moment if the library for calls hangs, for the recorder then ends itself and Docker starts it again.

## Try every way that a call can go

```bash
python3 org-rs/scribe/sim/calls_pair.py --build
```

This starts organizations of its own in containers, with the servers of this page and four people who are no persons. They call each other, are cut off, change networks, agree and disagree, and one of them tries to get into a call of others. Nothing in it is reachable from outside, and nothing of it is left afterwards. `report.json` says of every scenario what was expected and what happened. It needs Docker with Compose and Buildx, Python 3 and `openssl`.

After each call that was recorded one of them downloads the recording, has a stand-in for a speech service write it out, and adds the text. The stand-in knows by their sound all the lines that they can say, so every word can be compared, and when it was said.
