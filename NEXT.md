# Production roadmap

The [single-organizer service](docs/atproto-spaces.md) supports demo and
Google Calendar. Keep the following work separate from the migration.

## Before public bookings

- Exercise ATProto consent, session refresh after restart, revocation and
  reauthorization on the target PDS. Test host credential rotation and
  recovery. Verify that setup permissions are absent during normal use.
- Test OAuth and invitation delivery with a dedicated Google account.
  Verify all-day and recurring events, time zones, partial free/busy errors,
  rate limits, network failures and ambiguous inserts.
- Define allowed hours, booking duration, notice, buffers and booking horizon.
  Add request limits and abuse controls for the public endpoints.
- Set a retention policy with the organizer. Design redaction that preserves
  reservation order and prevents key reuse. Test backup and restoration.
- Add privacy-safe diagnostics for provider failures, pending bookings,
  latency and conflicts. Test that logs omit credentials and attendee data.
- Automate generation, schema validation, formatting, Clippy, integration
  tests against a disposable PDS and dependency checks in CI.

## Extending the scheduling model

- Add authenticated cancellation and rescheduling with idempotent provider
  updates. Preserve interval immutability and keep terminal records.
- Add an operator workflow for stuck pending bookings and externally
  changed events. Test interruptions between each write.
- Measure the cost of scanning long histories before expanding beyond one
  organizer. Preserve direct authoritative reads for reservation decisions.
- Consider meeting types, multiple calendars, Microsoft Graph and CalDAV
  after verifying equivalent booking and credential behavior.
