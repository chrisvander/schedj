# Schedj

Schedj is a Rust/Axum scheduling service for one organizer. Guests can book
while the organizer is offline. The service and organizer's PDS must stay
online. Google mode also needs access to Google Calendar.

Bookings live in the organizer's personal ATProto Space. Demo mode uses the
same private storage and skips calendar invitations. Google mode checks and
writes the authorized user's **primary** calendar. Neither mode needs an
application database.

## Build

Use stable Rust with rustfmt and Clippy, and [just](https://just.systems/).

```sh
just install-esquema
just gen
cargo build --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
```

Run `just gen` after cloning and after changing `lexicons/`. The generated
crate is ignored by Git. The Space definition is separate in
[`spaces/schedule.json`](spaces/schedule.json) because the pinned Rust
generator handles records and XRPC methods.

## Connect the organizer

Follow the [setup and migration guide](docs/atproto-spaces.md) for the HTTPS
origin, Space permissions and encrypted credentials. Run `schedj init` once,
then `schedj connect`, then `schedj google` if using Google. Start
`schedj serve` with the same credentials and state directory. Use a
disposable account for demo bookings. They persist on the PDS.

## Try the API

Replace the example DID with the configured organizer's DID or verified handle.
The following commands **write a booking**. In Google mode a successful booking
sends an invitation.

```sh
curl -sS -G http://127.0.0.1:3000/xrpc/com.schedj.getAvailability \
  --data-urlencode actor=did:plc:replacewithorganizerdid \
  --data-urlencode start=2030-01-02T09:00:00Z \
  --data-urlencode end=2030-01-02T11:00:00Z \
  --data-urlencode durationMinutes=30

curl -sS http://127.0.0.1:3000/xrpc/com.schedj.book \
  -H 'Content-Type: application/json' \
  -d '{
    "actor": "did:plc:replacewithorganizerdid",
    "start": "2030-01-02T09:00:00Z",
    "end": "2030-01-02T09:30:00Z",
    "attendeeName": "Demo Attendee",
    "attendeeEmail": "guest@example.com",
    "idempotencyKey": "demo-booking-0001"
  }'
```

Send a random key (for example a UUID) per request and reuse it on retries.
An identical confirmed request returns the same booking ID. Changed input
under that key returns 400. Occupied times return 409. Uncertain outcomes
return 503 and may leave a pending reservation. Retry with the original key.

Availability returns up to 1,000 slots, 30 minutes by default. Durations
range from 1 to 1,440 minutes. Both endpoints accept positive half-open
intervals of at most 31 days. The public profile's `bookingEnabled: false`
pauses both endpoints. A missing profile allows scheduling.

`GET /health/live` checks the server. `GET /health/ready` checks personal
Space access and Google free/busy when configured. Both return 204 on success.
