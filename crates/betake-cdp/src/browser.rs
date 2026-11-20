use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use crate::command::{BrowserScope, Command, PageScope};
use crate::connection::{Connection, Events};
use crate::error::{Disconnect, Error};
use crate::event::Event;
use crate::process::{self, Executable, ProfileDir};
use crate::protocol::browser::{GetVersion, Version};
use crate::protocol::target::{AttachToTarget, CreateTarget, SessionId, TargetId};

#[derive(Debug)]
pub struct Browser {
    connection: Connection,
    events: Events,
    process: Arc<Mutex<process::Process>>,
    group: u32,
    version: Version,
    profile: ProfileDir,
}

impl Browser {
    pub async fn launch(executable: &Executable) -> Result<Self, Error> {
        let launched = process::launch(executable)?;
        let group = launched.process.group();
        let process = Arc::new(Mutex::new(launched.process));
        let (connection, events) =
            Connection::start(launched.commands, launched.replies, Arc::clone(&process));
        let version = connection.call(None, &GetVersion {}).await;
        let mut browser = Self {
            connection,
            events,
            process,
            group,
            version: Version::default(),
            profile: launched.profile,
        };
        browser.version = version?;
        Ok(browser)
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn process_group(&self) -> u32 {
        self.group
    }

    pub fn profile(&self) -> &Path {
        self.profile.path()
    }

    pub async fn call<C: Command<Scope = BrowserScope>>(
        &self,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection.call(None, &command).await
    }

    pub async fn next_event(&mut self) -> Result<Event, Error> {
        next(&mut self.events, &self.connection).await
    }

    pub async fn open_page(&self) -> Result<Page, Error> {
        let target = self.call(CreateTarget::blank()).await?.target_id;
        let session = self
            .call(AttachToTarget::new(target.clone()))
            .await?
            .session_id;
        let events = self.connection.claim(&session).ok_or(Error::Detached)?;
        Ok(Page {
            connection: self.connection.clone(),
            target,
            session,
            events,
        })
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.connection.end(Disconnect::Closed);
        let _ = self
            .process
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .terminate();
    }
}

async fn next(events: &mut Events, connection: &Connection) -> Result<Event, Error> {
    match events.recv().await {
        Some(event) => Ok(event),
        None => Err(connection.ended().map_or(Error::Detached, Error::from)),
    }
}

#[derive(Debug)]
pub struct Page {
    connection: Connection,
    target: TargetId,
    session: SessionId,
    events: Events,
}

impl Page {
    pub fn target(&self) -> &TargetId {
        &self.target
    }

    pub fn session(&self) -> &SessionId {
        &self.session
    }

    pub async fn call<C: Command<Scope = PageScope>>(
        &self,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection.call(Some(&self.session), &command).await
    }

    pub async fn next_event(&mut self) -> Result<Event, Error> {
        next(&mut self.events, &self.connection).await
    }
}
