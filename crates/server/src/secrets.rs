use atrium_api::types::string::Did;
use atrium_common::store::Store;
use atrium_oauth::store::session::{Session, SessionStore};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{fs, io, path::PathBuf, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

pub fn credential(name: &str) -> anyhow::Result<String> {
    Ok(fs::read_to_string(PathBuf::from(std::env::var("CREDENTIALS_DIRECTORY")?).join(name))?.trim().to_owned())
}

#[derive(Clone)]
pub struct Secrets(pub Did, pub &'static str);

impl Secrets {
    fn file(&self, kind: &str) -> io::Result<PathBuf> {
        let dir = std::env::var_os("STATE_DIRECTORY").ok_or(io::ErrorKind::NotFound)?;
        Ok(PathBuf::from(dir).join(format!("{}-{:x}", kind, Sha256::digest(self.0.as_bytes()))))
    }

    pub async fn load<T: DeserializeOwned>(&self, kind: &str) -> io::Result<T> {
        let out =
            Command::new("systemd-creds").args(["decrypt", "--user"]).arg(self.file(kind)?).arg("-").output().await?;
        if !out.status.success() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    pub async fn save(&self, kind: &str, value: &impl Serialize) -> io::Result<()> {
        let path = self.file(kind)?;
        let tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        let mut child = Command::new("systemd-creds")
            .args(["encrypt", "--user", "--name"])
            .arg(path.file_name().unwrap())
            .args(["-", "-"])
            .stdin(Stdio::piped())
            .stdout(tmp.reopen()?)
            .spawn()?;
        child.stdin.take().unwrap().write_all(&serde_json::to_vec(value)?).await?;
        if !child.wait().await?.success() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }

        tmp.as_file().sync_all()?;
        tmp.persist(&path)?;
        fs::File::open(path.parent().unwrap())?.sync_all()
    }
}

impl SessionStore for Secrets {}
impl Store<Did, Session> for Secrets {
    type Error = io::Error;
    async fn get(&self, key: &Did) -> io::Result<Option<Session>> {
        if key != &self.0 || !self.file(self.1)?.try_exists()? {
            return Ok(None);
        }
        self.load(self.1).await.map(Some)
    }
    async fn set(&self, key: Did, value: Session) -> io::Result<()> {
        if key != self.0 || value.token_set.sub != key || value.token_set.refresh_token.is_none() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.save(self.1, &value).await
    }
    async fn del(&self, key: &Did) -> io::Result<()> {
        if key == &self.0 {
            self.clear().await?
        }
        Ok(())
    }
    async fn clear(&self) -> io::Result<()> {
        fs::remove_file(self.file(self.1)?)
    }
}
