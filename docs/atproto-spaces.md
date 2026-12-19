# Operating Schedj with a personal Space

## Before enabling bookings

Use a PDS with [Spaces](https://atproto.com/specs/space) and granular
[OAuth permissions](https://atproto.com/specs/permission). Verify the PDS
honors create-only conflicts and returns current reads before moving data.
A personal Space provides access control. **The PDS operator and authorized
apps can read attendee details.** Confirm this is acceptable. Keep the Space
personal and give only Schedj write access to the booking collection.

Run one service process for the organizer. It needs the organizer's DID,
a stable public HTTPS origin and encrypted OAuth state. A reverse proxy
should forward the metadata, JWKS, callback and XRPC paths to the configured
listener. Exclude callback query strings, authorization URLs, authorization
headers and bodies from logs. Restrict setup to a trusted operator. Protect
the guest endpoints against abuse before public exposure. Anyone who can
reach them can request time and trigger invitations. There are no working
hours, minimum notice or future-only restrictions in this release.

## Credentials and setup

Use a dedicated Linux user on a host with a running systemd user manager
and working `systemd-creds --user` (systemd 256 or later). Run setup and
serve as the same user on the same host. Keep that user manager running after
logout for unattended use. There is no plaintext fallback.

1. Build as in the [README](../README.md). Copy `.env.example` to `.env`.
   Set `SCHEDJ_ORIGIN` to the externally reachable HTTPS origin without a
   trailing slash, `SCHEDJ_DID` to the organizer DID, and `SCHEDJ_PROVIDER`
   to `demo` or `google`. The example below loads this file through systemd.
2. Create the OAuth signing key once. This example uses Node only for local
   key generation. Store the encrypted result outside the checkout.

   ```bash
   umask 077
   creds="$HOME/.config/schedj"
   mkdir -p "$creds"
   node -e 'const {privateKey}=require("node:crypto").generateKeyPairSync("ec",{namedCurve:"prime256v1"})
     console.log(JSON.stringify({...privateKey.export({format:"jwk"}),kid:"schedj"}))' |
     systemd-creds encrypt --user --name=at-key - "$creds/at-key.cred"
   ```

3. For Google, enable the Calendar API, create a Web OAuth client, register
   `$SCHEDJ_ORIGIN/oauth/google` as its exact redirect URI and put the client
   ID in `GOOGLE_CLIENT_ID`. Supply the secret through a hidden prompt.

   ```bash
   systemd-ask-password 'Google client secret' |
     systemd-creds encrypt --user --name=google-secret - "$creds/google-secret.cred"
   ```

4. From the repository root, define this Bash helper. It mounts decrypted
   static credentials at runtime and creates a persistent, private directory
   for encrypted session files. For demo mode omit the Google credential.

   ```bash
   run_schedj() {
     local options=()
     if [[ -f "$creds/google-secret.cred" ]]; then
       options+=(-p "LoadCredentialEncrypted=google-secret:$creds/google-secret.cred")
     fi
     systemd-run --user --unit="schedj-$1" --collect --wait --pipe \
       -p "EnvironmentFile=$PWD/.env" -p StateDirectory=schedj -p StateDirectoryMode=0700 \
       -p "LoadCredentialEncrypted=at-key:$creds/at-key.cred" \
       "${options[@]}" "$PWD/target/debug/schedj" "$1"
   }
   ```

5. Run each setup command separately. Open its printed URL privately, approve
   the expected account and wait for the callback to report success. Stop
   that setup process from another terminal with `systemctl --user stop
   schedj-init` (substitute the command name). Only one command can bind the port.

   | Command | Authorization |
   | --- | --- |
   | `run_schedj init` | Uses `/setup-metadata.json` with `manage=create` and `read_self` on the organizer's schedule. Creates or verifies a personal Space, then revokes the setup session. Skip for an existing verified Space. |
   | `run_schedj connect` | Uses `/client-metadata.json` with `atproto` and `space:com.schedj.schedule?skey=self&action=read_self&action=create&action=update&collection=com.schedj.booking`. |
   | `run_schedj google` | Google mode only. Select the correct primary account. Grants `calendar.freebusy` and `calendar.events.owned` with offline access and PKCE. The latter covers all owned calendars even though Schedj uses only `primary`. |
   | `run_schedj serve` | Starts the API using the stored grants. For continuous service use the same properties in a persistent user unit. |

Both ATProto flows use `/oauth/atproto`, private-key JWT authentication,
DPoP and `/jwks.json`. The configured DID must match the OAuth subject.
A separate setup credential keeps Space management out of normal operation.
If setup is interrupted, revoke the setup grant at the PDS. Re-run
`connect` or `google` after revocation, a lost encryption key, an expired
refresh grant or an interrupted token rotation. Google apps left in external
testing may have short-lived refresh grants.

The service reads static secrets from `CREDENTIALS_DIRECTORY`. It encrypts
the ATProto session (including DPoP key) and Google refresh token under
`STATE_DIRECTORY`, separately by DID, and replaces each file atomically.
Only access to the credential host and service identity should grant use of
these keys. A compromised service can still use its delegated permissions.
A managed secret store with versioned writes is an alternative for another
host environment and would require a replacement for `secrets.rs`. Keep
credentials out of public records, private Spaces, logs and source control.

## Why overlapping bookings compete

The authority and repo are both the organizer DID. All bookings use
`at:space/<did>/com.schedj.schedule/self`. Only display settings come from
the public `com.schedj.actor.profile/self`. Guest requests never supply a
PDS URL, repo, collection or record key.

1. Read the organizer PDS directly. Verify the personal policy. Bracket all
   `listRecords` pages with `getLatestCommit` and repeat a changing scan.
   Allow an absent first commit only with an empty result. Reject gaps,
   malformed records and unknown statuses. A sync feed or AppView never
   decides whether to book. Handle lookup also checks the DID document.
2. Search `com.schedj.booking` for the SHA-256 digest of the retry key.
   Require the original interval and attendee fields for a replay.
   Pending and confirmed intervals block any request for which
   `existing.start < end && start < existing.end`. Check Google free/busy
   when configured.
3. Every writer seeing records 1 through N attempts **createRecord(N+1)**.
   09:10–09:20 and 09:15–09:25 therefore compete for the same key.
   On `RecordAlreadyExists`, reread the schedule and check again, up to
   three retries. 09:20–09:30 can still succeed after 09:10–09:20.
   Persistent contention returns 503. Demo creates a confirmed record directly.
4. Google bookings start pending. Only the winning creator rechecks free/busy
   and inserts an event. Its ID is the booking UUID without dashes. A busy
   recheck or explicit insert rejection (HTTP 400) marks the record failed.
   A matching confirmed event must be written back to the Space before
   success is returned. An external calendar edit can still race the Google
   insert. Google and the PDS have no shared transaction.
5. On restart or an identical retry, pending records are checked by Google
   event ID. A missing, mismatched or unreachable event leaves time blocked.
   There is no blind second insert or automatic expiry. If a crash happened
   before the insert, stop writers, verify the primary calendar and mark the
   record failed only once absence is certain. Preserve all identifying and
   interval fields. Recheck before resuming writes.

**Never delete a booking or reuse its key.** Keep failed and cancelled rows.
Only status transitions that retain or release an existing interval are safe.
Changing times or reopening a failed row would invalidate the concurrency
argument. Direct edits in Google do not update confirmed bookings. Scans grow
with history. This design targets one organizer with modest booking volume.

## Cutover and verification

- A new installation has nothing to import. For a legacy database, stop all
  writers, take a protected backup and reconcile unknown outcomes against the
  calendar before cutover. No database importer runs on startup.
- Export only this organizer's bookings. Assign consecutive keys in creation
  order, preserve booking IDs, timestamps, statuses and private fields, and
  hash original retry keys once. Resolve Google events with legacy IDs before
  importing pending rows. Reauthorize credentials separately. Use a trusted
  offline migration client with Space permissions to create each record.
- Compare counts, IDs, blocking intervals and retry results against the frozen
  source. Check that anonymous callers and another DID cannot fetch a record
  and that public `repo.getRecord` cannot see it. Test a restart with the
  organizer signed out. Verify a Google invitation and subsequent replay
  against a dedicated test account.
- Run the race test against a **disposable demo organizer** on port 3000.
  It writes two permanent reservations. Run
  `SCHEDJ_TEST_DID=did:plc:... cargo test -p schedj reservation_race -- --ignored`.
- Switch traffic only after verification. If reverting after new bookings,
  stop ingress first and reconcile all new Space rows and Google events
  into the rollback target. Never run the old and new writers concurrently.
