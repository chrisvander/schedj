use anyhow::{Result, ensure};
use atrium_api::{
    client::{AtpServiceClient, com::atproto::Service},
    com::atproto::{repo::get_record, space::*},
    types::{Collection, TryFromUnknown, Union, string::Did},
};
use atrium_xrpc::{Error::XrpcResponse, XrpcClient, error::XrpcErrorKind::Custom};
use lexicons::com::schedj::actor::{Profile, profile};
use serde_json::{from_value, json, to_value};

pub struct Space<T: XrpcClient + Send + Sync> {
    pub did: Did,
    uri: String,
    api: Service<T>,
}

impl<T: XrpcClient + Send + Sync> Space<T> {
    pub fn new(did: Did, session: T) -> Self {
        let uri = format!("at:space/{}/com.schedj.schedule/self", did.as_str());
        Self { did, uri, api: AtpServiceClient::new(session).service.com.atproto }
    }

    pub async fn provision(&self) -> Result<()> {
        let input = json!({"spaceType":"com.schedj.schedule","skey":"self",
                           "policy":{"$type":"com.atproto.personalspace.policy"}});
        match self.api.space.create_space(from_value(input)?).await {
            Err(XrpcResponse(e)) if matches!(e.error, Some(Custom(create_space::Error::SpaceAlreadyExists(_)))) => (),
            other => ensure!(other?.space == self.uri),
        }
        self.check().await
    }

    pub async fn check(&self) -> Result<()> {
        let info = self.api.space.get_space(get_space::ParametersData { space: self.uri.clone() }.into()).await?;
        use get_space::OutputPolicyRefs::ComAtprotoPersonalspacePolicyMain as Personal;
        ensure!(info.space == self.uri && matches!(info.policy, Union::Refs(Personal(_))));
        Ok(())
    }

    pub async fn enabled(&self) -> Result<bool> {
        let params = json!({"repo":self.did,"collection":Profile::NSID,"rkey":"self"});
        match self.api.repo.get_record(from_value(params)?).await {
            Err(XrpcResponse(e)) if matches!(e.error, Some(Custom(get_record::Error::RecordNotFound(_)))) => Ok(true),
            result => Ok(profile::Record::try_from_unknown(result?.data.value)?.booking_enabled),
        }
    }

    async fn commit(&self) -> Result<Option<defs::Commit>> {
        let params = get_latest_commit::ParametersData { repo: self.did.clone(), space: self.uri.clone() };
        match self.api.space.get_latest_commit(params.into()).await {
            // A newly provisioned personal Space has no commit until its first record.
            Err(XrpcResponse(e)) if matches!(e.error, Some(Custom(get_latest_commit::Error::RepoNotFound(_)))) => {
                Ok(None)
            }
            result => {
                let commit = result?.data.commit;
                ensure!(commit.space == self.uri && commit.repo == self.did);
                Ok(Some(commit))
            }
        }
    }

    pub async fn list<C: Collection>(&self) -> Result<Vec<C::Record>> {
        self.check().await?;
        let mut before = self.commit().await?;
        for _ in 0..=3 {
            let rows = self.pages::<C>().await?;
            let after = self.commit().await?;
            if before == after {
                ensure!(before.is_some() || rows.is_empty());
                return Ok(rows);
            }
            before = after;
        }
        anyhow::bail!("schedule changed during pagination")
    }

    async fn pages<C: Collection>(&self) -> Result<Vec<C::Record>> {
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = json!({"space":self.uri,"repo":self.did,"collection":C::NSID,"cursor":cursor});
            let page = self.api.space.list_records(from_value(params)?).await?.data;
            for r in page.records {
                let key = r.rkey.as_str().parse::<usize>()?;
                let value = to_value(&r.value)?;
                ensure!(r.collection == C::nsid() && value["$type"] == C::NSID && r.rkey.as_str() == key.to_string());
                rows.push((key, from_value(value)?));
            }
            if page.cursor.is_none() {
                break;
            }
            ensure!(cursor != page.cursor);
            cursor = page.cursor;
        }
        rows.sort_unstable_by_key(|r| r.0);
        ensure!(rows.iter().enumerate().all(|(i, r)| r.0 == i + 1));
        Ok(rows.into_iter().map(|r| r.1).collect())
    }

    // Only create-if-absent arbitrates reservations. Never upsert a new reservation.
    pub async fn create<C: Collection>(&self, key: usize, row: &C::Record) -> Result<bool> {
        let input = self.write::<C>(key, row)?;
        match self.api.space.create_record(from_value(input)?).await {
            Err(XrpcResponse(e)) if matches!(e.error, Some(Custom(create_record::Error::RecordAlreadyExists(_)))) => {
                Ok(false)
            }
            result => {
                ensure!(result?.uri == format!("{}/{}/{}/{}", self.uri, self.did.as_str(), C::NSID, key));
                Ok(true)
            }
        }
    }

    fn write<C: Collection>(&self, key: usize, row: &C::Record) -> Result<serde_json::Value> {
        let mut record = to_value(row)?;
        record["$type"] = json!(C::NSID);
        Ok(json!({"space":self.uri,"repo":self.did,"collection":C::NSID,"rkey":key.to_string(),"record":record}))
    }

    pub async fn put<C: Collection>(&self, key: usize, row: &C::Record) -> Result<()> {
        self.check().await?;
        self.api.space.put_record(from_value(self.write::<C>(key, row)?)?).await?;
        Ok(())
    }
}
