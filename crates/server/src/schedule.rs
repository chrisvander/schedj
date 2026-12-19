use crate::{
    api::{Error::*, Result},
    atproto::Space,
    calendar::Google,
    resolvers,
};
use atrium_api::types::string::{AtIdentifier, Datetime};
use atrium_common::resolver::Resolver;
use atrium_xrpc::XrpcClient;
use chrono::Duration;
use lexicons::com::schedj::{
    Booking, book,
    booking::{Record, RecordData},
    get_availability::{self as available, AvailabilitySlotData as Slot},
};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

pub struct App<T: XrpcClient + Send + Sync> {
    pub space: Space<T>,
    pub google: Option<Google>,
}

fn blocks(row: &Record) -> bool {
    matches!(row.status.as_str(), "pending" | "confirmed")
}

fn valid_range(start: &Datetime, end: &Datetime) -> bool {
    let span = *end.as_ref() - *start.as_ref();
    span > Duration::zero()
        && span <= Duration::days(31)
        && [start, end].iter().all(|t| t.as_ref().timestamp_nanos_opt().is_some())
}

fn overlaps(a: &Datetime, b: &Datetime, c: &Datetime, d: &Datetime) -> bool {
    a < d && c < b
}

fn slots(start: Datetime, end: Datetime, minutes: u16, mut busy: Vec<Slot>) -> available::Output {
    let duration = Duration::minutes(minutes.into());
    busy.retain(|r| overlaps(&start, &end, &r.start, &r.end));
    busy.sort_by(|a, b| a.start.cmp(&b.start));
    busy.push(Slot { start: end.clone(), end });
    let mut slots = vec![];
    let mut cursor = start;
    for range in busy {
        while slots.len() < 1000 && *range.start.as_ref() - *cursor.as_ref() >= duration {
            let next = Datetime::new(*cursor.as_ref() + duration);
            slots.push(Slot { start: cursor, end: next.clone() }.into());
            cursor = next;
        }
        cursor = cursor.max(range.end);
    }
    available::OutputData { slots, generated_at: Datetime::now() }.into()
}

fn output(r: Record) -> book::Output {
    let RecordData { booking_id, status, start, end, created_at, .. } = r.data;
    book::OutputData { booking_id, status, start, end, created_at }.into()
}

impl<T: XrpcClient + Send + Sync> App<T> {
    async fn validate(&self, actor: &AtIdentifier, start: &Datetime, end: &Datetime) -> Result<()> {
        let valid = match actor {
            AtIdentifier::Did(d) => d == &self.space.did,
            AtIdentifier::Handle(h) => {
                let config = resolvers();
                let did = config.handle_resolver.resolve(h).await.map_err(|_| CalendarUnavailable)?;
                if did != self.space.did {
                    return Err(InvalidRequest);
                }
                let doc = config.did_resolver.resolve(&did).await.map_err(|_| CalendarUnavailable)?;
                doc.also_known_as.unwrap_or_default().contains(&format!("at://{}", h.as_str()))
            }
        };
        if !valid || !valid_range(start, end) {
            return Err(InvalidRequest);
        }
        if !self.space.enabled().await? {
            return Err(CalendarUnavailable);
        }
        Ok(())
    }

    async fn records(&self) -> anyhow::Result<Vec<Record>> {
        let rows = self.space.list::<Booking>().await?;
        for r in &rows {
            anyhow::ensure!(r.start < r.end && (blocks(r) || matches!(r.status.as_str(), "failed" | "cancelled")));
        }
        Ok(rows)
    }

    pub async fn busy(&self, start: &Datetime, end: &Datetime) -> anyhow::Result<Vec<Slot>> {
        match &self.google {
            Some(g) => g.busy(start, end).await,
            None => Ok(vec![]),
        }
    }

    pub async fn availability(&self, q: available::ParametersData) -> Result<available::Output> {
        self.validate(&q.actor, &q.start, &q.end).await?;
        let (rows, mut busy) = tokio::try_join!(self.records(), self.busy(&q.start, &q.end))?;
        busy.extend(rows.into_iter().filter(blocks).map(|r| Slot { start: r.data.start, end: r.data.end }));
        Ok(slots(q.start, q.end, q.duration_minutes.map(u16::from).unwrap_or(30), busy))
    }

    pub async fn recover(&self) -> anyhow::Result<()> {
        for (i, row) in self.records().await?.into_iter().enumerate() {
            if row.status == "pending" && self.finish(i + 1, row, false).await.is_err() {
                eprintln!("Booking {} remains pending. Check provider before retrying.", i + 1);
            }
        }
        Ok(())
    }

    async fn finish(&self, key: usize, mut row: Record, create: bool) -> Result<book::Output> {
        let google = self.google.as_ref().ok_or(CalendarUnavailable)?;
        let success =
            (!create || google.busy(&row.start, &row.end).await?.is_empty()) && google.event(&row, create).await?;
        row.status = if success { "confirmed" } else { "failed" }.into();
        row.updated_at = Datetime::now();
        self.space.put::<Booking>(key, &row).await?;
        if !success {
            return Err(SlotUnavailable);
        }
        Ok(output(row))
    }

    pub async fn book(&self, b: book::InputData) -> Result<book::Output> {
        self.validate(&b.actor, &b.start, &b.end).await?;
        if b.attendee_name.trim().is_empty()
            || b.attendee_name.len() > 200
            || b.attendee_name.graphemes(true).count() > 100
            || !(3..=320).contains(&b.attendee_email.len())
            || !b.attendee_email.contains('@')
            || !(16..=128).contains(&b.idempotency_key.len())
            || b.message.as_ref().is_some_and(|m| m.len() > 2000 || m.graphemes(true).count() > 1000)
            || b.attendee_time_zone.as_ref().is_some_and(|s| !(1..=100).contains(&s.len()))
        {
            return Err(InvalidRequest);
        }
        let hash = format!("{:x}", Sha256::digest(b.idempotency_key.as_bytes()));
        let id = Uuid::new_v4();
        let pending = self.google.is_some();
        let now = Datetime::now();
        let row: Record = RecordData {
            booking_id: id.to_string(),
            idempotency_key_hash: hash,
            status: if pending { "pending" } else { "confirmed" }.into(),
            start: b.start,
            end: b.end,
            attendee_email: b.attendee_email,
            attendee_name: b.attendee_name,
            attendee_time_zone: b.attendee_time_zone,
            message: b.message,
            provider_event_id: self.google.as_ref().map(|_| id.simple().to_string()),
            created_at: now.clone(),
            updated_at: now,
        }
        .into();
        for _ in 0..=3 {
            let rows = self.records().await?;
            if let Some((i, prev)) =
                rows.iter().enumerate().find(|(_, r)| r.idempotency_key_hash == row.idempotency_key_hash)
            {
                if prev.start != row.start
                    || prev.end != row.end
                    || prev.attendee_name != row.attendee_name
                    || prev.attendee_email != row.attendee_email
                    || prev.message != row.message
                    || prev.attendee_time_zone != row.attendee_time_zone
                {
                    return Err(InvalidRequest);
                }
                if !blocks(prev) {
                    return Err(SlotUnavailable);
                }
                if prev.status == "pending" {
                    return self.finish(i + 1, prev.clone(), false).await;
                }
                return Ok(output(prev.clone()));
            }
            if rows.iter().any(|r| blocks(r) && overlaps(&row.start, &row.end, &r.start, &r.end))
                || !self.busy(&row.start, &row.end).await?.is_empty()
            {
                return Err(SlotUnavailable);
            }
            let key = rows.len() + 1;
            if self.space.create::<Booking>(key, &row).await? {
                return if pending { self.finish(key, row, true).await } else { Ok(output(row)) };
            }
        }
        Err(CalendarUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query;

    #[test]
    fn bounded_query_and_half_open_slots() {
        let query = "/?actor=demo.test&start=2030-01-01T09:00:00Z&end=2030-01-01T10:00:00Z&durationMinutes=";
        let parse = |n| Query::<available::ParametersData>::try_from_uri(&format!("{query}{n}").parse().unwrap());
        assert!(parse(0).is_err() && parse(1441).is_err());
        let Query(q) = parse(10).unwrap();
        let at = |m| Datetime::new(*q.start.as_ref() + Duration::minutes(m));
        assert_eq!(q.start, at(0));
        assert!(valid_range(&q.start, &q.end));
        assert!(!valid_range(&q.end, &q.start) && !valid_range(&q.start, &at(32 * 1440)));
        let busy = vec![Slot { start: at(15), end: at(30) }, Slot { start: at(10), end: at(20) }];
        let result = slots(q.start.clone(), q.end, q.duration_minutes.unwrap().into(), busy);
        assert_eq!(result.slots.len(), 4);
        assert_eq!(result.slots[0].end, at(10));
        assert_eq!(result.slots[1].start, at(30));
    }

    #[tokio::test]
    #[ignore = "writes bookings to a running demo with a disposable organizer"]
    async fn reservation_race() {
        let actor = std::env::var("SCHEDJ_TEST_DID").unwrap();
        let start = Datetime::now();
        let day = Duration::days(1 + i64::from(Uuid::new_v4().as_bytes()[0]));
        let at = |m: i64| Datetime::new(*start.as_ref() + day + Duration::minutes(m));
        let http = reqwest::Client::new();
        let book = async |m: i64, key: &str| {
            let input = serde_json::json!({
                "actor":actor, "start":at(m), "end":at(m+10),
                "attendeeName":"Test", "attendeeEmail":"guest@example.test", "idempotencyKey":key
            });
            http.post("http://127.0.0.1:3000/xrpc/com.schedj.book").json(&input).send().await.unwrap()
        };
        let keys = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
        let (a, b) = tokio::join!(book(10, &keys[0]), book(15, &keys[1]));
        let (m, winner, loser, key) = if a.status() == 200 { (10, a, b, &keys[0]) } else { (15, b, a, &keys[1]) };
        assert_eq!(loser.status(), 409);
        let first = winner.error_for_status().unwrap().json::<book::Output>().await.unwrap();
        assert_eq!(first, book(m, key).await.json::<book::Output>().await.unwrap());
        assert_eq!(book(m + 10, key).await.status(), 400);
        assert_eq!(book(m + 10, &Uuid::new_v4().to_string()).await.status(), 200);
    }
}
