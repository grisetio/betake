use std::path::{Path, PathBuf};

use betake_pipe::ChannelClosed;

use crate::command::{BrowserScope, Command, PageScope};
use crate::connection::{Connection, EVENT_BACKLOG_BYTES, Events, Pending};
use crate::error::{Disconnect, Error};
use crate::event::Event;
use crate::process::{self, Executable, LaunchConfig, Owner};
use crate::protocol::browser::{GetVersion, Version};
use crate::protocol::target::{AttachToTarget, CreateTarget, SessionId, TargetId};

#[derive(Debug)]
pub struct EventStream {
    connection: Connection,
    events: Events,
}

impl EventStream {
    pub async fn next(&mut self) -> Result<Event, Error> {
        next(&mut self.events, &self.connection).await
    }

    pub fn try_next(&mut self) -> Result<Option<Event>, Error> {
        match self.events.try_recv() {
            Ok(event) => Ok(event),
            Err(ChannelClosed) => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }
}

#[derive(Debug)]
pub struct Browser {
    connection: Connection,
    events: Option<Events>,
    version: Version,
    group: u32,
    profile: PathBuf,
    _owner: Owner,
}

impl Browser {
    pub async fn launch(executable: &Executable) -> Result<Self, Error> {
        Self::launch_with(executable, &LaunchConfig::default()).await
    }

    pub async fn launch_with(
        executable: &Executable,
        config: &LaunchConfig,
    ) -> Result<Self, Error> {
        let launched = process::launch(executable, config)?;
        let (connection, events) = Connection::start(
            launched.commands,
            launched.replies,
            launched.owner.teardown(),
            EVENT_BACKLOG_BYTES,
        );
        let version = connection.call(None, &GetVersion {}).await?;
        Ok(Self {
            connection,
            events: Some(events),
            version,
            group: launched.group,
            profile: launched.profile,
            _owner: launched.owner,
        })
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn process_group(&self) -> u32 {
        self.group
    }

    pub fn profile(&self) -> &Path {
        &self.profile
    }

    pub async fn shutdown(&self) {
        self.connection.close().await;
    }

    pub async fn close(self) {
        self.connection.close().await;
    }

    pub async fn call<C: Command<Scope = BrowserScope>>(
        &self,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection.call(None, &command).await
    }

    pub fn take_events(&mut self) -> Option<EventStream> {
        let events = self.events.take()?;
        Some(EventStream {
            connection: self.connection.clone(),
            events,
        })
    }

    pub async fn next_event(&mut self) -> Result<Event, Error> {
        let events = self.events.as_mut().ok_or(Error::Detached)?;
        next(events, &self.connection).await
    }

    pub fn attach_claimed(&self, target: TargetId, session: SessionId) -> Result<Page, Error> {
        let events = self.connection.claim(&session).ok_or(Error::Detached)?;
        Ok(Page {
            connection: self.connection.clone(),
            target,
            session,
            events: Some(events),
        })
    }

    pub fn discard_session(&self, session: &SessionId) {
        drop(self.connection.claim(session));
    }

    pub async fn open_page(&self) -> Result<Page, Error> {
        let target = self.call(CreateTarget::blank()).await?.target_id;
        let session = self
            .call(AttachToTarget::new(target.clone()))
            .await?
            .session_id;
        self.attach_claimed(target, session)
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.connection.end(Disconnect::Closed);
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
    events: Option<Events>,
}

impl Page {
    pub fn target(&self) -> &TargetId {
        &self.target
    }

    pub fn session(&self) -> &SessionId {
        &self.session
    }

    pub fn send<C: Command<Scope = PageScope>>(&self, command: &C) -> Result<Pending<C>, Error> {
        self.connection.send(Some(&self.session), command)
    }

    pub async fn call<C: Command<Scope = PageScope>>(
        &self,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection.call(Some(&self.session), &command).await
    }

    pub fn take_events(&mut self) -> Option<EventStream> {
        let events = self.events.take()?;
        Some(EventStream {
            connection: self.connection.clone(),
            events,
        })
    }

    pub async fn next_event(&mut self) -> Result<Event, Error> {
        let events = self.events.as_mut().ok_or(Error::Detached)?;
        next(events, &self.connection).await
    }

    pub fn attach_claimed(&self, target: TargetId, session: SessionId) -> Result<Self, Error> {
        let events = self.connection.claim(&session).ok_or(Error::Detached)?;
        Ok(Self {
            connection: self.connection.clone(),
            target,
            session,
            events: Some(events),
        })
    }
}
