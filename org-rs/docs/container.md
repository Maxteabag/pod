# Run the organization in a container

Build from the repository root. The build needs BuildKit, which current Docker uses by default.

```bash
docker build -f org-rs/deploy/Dockerfile -t pod-org-host:local .
docker run -d --name pod-org-host --restart unless-stopped --stop-timeout 15 \
  -p 127.0.0.1:8789:8789 -v pod_org_data:/data \
  -e POD_ORG_NAME="My Organization" pod-org-host:local
curl -fsS http://127.0.0.1:8789/healthz
docker logs pod-org-host   # the first start prints BOOTSTRAP_TOKEN
```

Or use the [compose file](../deploy/docker-compose.yml). Terminate HTTPS in front of the port. The proxy must

- take a request as large as the largest file that a member may send, which is 1 GiB unless `POD_ORG_MAX_FILE_MIB` says something else. nginx takes 1 MiB until `client_max_body_size` says more, and a tunnel or a hosted proxy may have a limit of its own,
- pass `Range` and `If-Range` on, with which players fetch a recording in parts, and
- send event streams (`text/event-stream`) on as they come. In nginx that is `proxy_buffering off`.

| Variable | In the image | Meaning |
| --- | --- | --- |
| `POD_ORG_DATA` | `/data` | Data directory |
| `POD_ORG_LISTEN` | `0.0.0.0:8789` | Address and port. The health check follows the port |
| `POD_ORG_NAME` | unset | Organization name |
| `POD_ORG_PUBLIC_URL` | unset | The HTTPS address of your proxy, such as `https://org.example.com`. Invitations then say where the organization is, and also come as an HTTPS link. The server does not start with anything else in it |
| `POD_ORG_PERSONAL` | unset | `true` if you run the organization for yourself, and not a company for its people. What its members may choose on their own computers is then open from the start: whether their own agents read what is shared with everybody, and whether contact details are taken out of what they share. You can still close either |
| `POD_ORG_MAX_FILE_MIB` | unset | How large a file may be that a member sends, in MiB. Unset, 1024. Whatever it says, a file is refused at its start where the disk has no room for it beside those that are on their way. What stays free is a gigabyte for the database and as much as the largest file has, for a backup that copies one file after the other onto the same disk, but no more than a tenth of the disk |
| `POD_ORG_UNSHOWN_FILES` | unset | What becomes of files that somebody sent and no artifact has ever shown. `delete`: they go seven days after they were last sent, except for members' pictures and what a message names. Unset or `keep`: they stay. Either way the log says how many there are, when the server starts and then once a day |
| `POD_ORG_BOOTSTRAP_TOKEN` | unset | First owner's token. Set it to keep the token out of the log |
| `POD_ORG_PUSH` | unset | How phones are told of [messages and calls](#notifications-on-phones) while the app is closed. Unset, they are not |
| `POD_ORG_CALLS`, `POD_ORG_CALLS_AUDIO` | unset | [Calls between members](calls.md) and their recordings. A second compose file sets them. Unset, nobody can call |

## Notifications on phones

An app that is open hears by itself of a message or a call. To tell a phone whose app is closed, and to let it ring, set `POD_ORG_PUSH` to one of these. The compose file takes it from the environment or from a file `.env` beside it.

| Value | Meaning |
| --- | --- |
| `{"url":"https://push.example.test"}` | A push relay that holds the key of the app. Each phone gives this organization a leave of its own and can take it back |
| `{"mode":"apns_direct","key_file":"/run/secrets/apns.p8","key_id":"KEY1234567","team_id":"TEAM123456","bundle_id":"test.example.app"}` | Apple itself, with your own key. It reaches only an app that your team signs, and no Android phone |
| `{"mode":"off"}` | Nothing, the same as unset |

The server does not start with a value it cannot use, and says what is wrong with it. `key_file` must be readable by the server alone (mode 0600). A client has no say in where a push is sent.

A push to an iPhone goes through Apple, and through the relay where you use one. Both can read what is in it: who wrote or calls, the address of your server, and the IDs of the organization, the phone, the conversation and the call. Both also see when a phone is told something.

An app can give your server a key for its phone. Names and words are then [sealed](../../contract/org/SPEC.md#sealed-for-the-phone) with it, and nobody on the way can read those. There is nothing to set up for it.

The words of a message are in a push only for those who ask for previews, and never where the policy of the organization keeps such words from outside services.

A push to [an Android phone](../../contract/org/SPEC.md#an-android-phone) goes through the relay and Google. Both see when this phone is told something, of which kind it is, and the IDs of the organization, the phone and the conversation. Names and words are not in it: the app reads them from your server.

While the app is closed, a phone is told nothing in any other way. To send nothing to any of these services, leave `POD_ORG_PUSH` unset.

## Data

`/data` holds the SQLite database and its write-ahead log, the organization's signing key and uploaded files. The process runs as uid and gid 999, so a bind mount must be writable by them. Use a local disk and one container per directory. Network and object-store mounts, Cloud Storage FUSE among them, cannot give SQLite the locks it needs.

To move an organization, stop it, copy the whole directory and start it in the new place. Never run both copies.

Before you update to a new version, stop the server and copy the whole directory. A copy made while it runs can lack what was written last, and this copy is the only way back. An older server must not run on data that a newer one has used: it would let administrators into [direct messages](../../contract/org/SPEC.md#rooms-from-before-and-going-back).

An older image kept its data in `/var/lib/pod-org-host` and listened on 8787. Mount the same volume at `/data` and publish 8789.
