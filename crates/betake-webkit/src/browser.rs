use std::path::{Path, PathBuf};

use betake_pipe::ChannelClosed;
use tokio::sync::watch;

use crate::command::{BrowserScope, Command, PageProxyScope, TargetScope};
use crate::connection::{
    BrowserEvents, Connection, EVENT_BACKLOG_BYTES, PageEvents, TargetSnapshot,
};
use crate::error::{Disconnect, Error};
use crate::event::{Event, PageEvent};
use crate::frame::TargetId;
use crate::process::{self, Executable, LaunchOptions, Owner};
use crate::protocol::playwright::{
    self, ContextId, CreateContext, CreatePage, Enable, GetInfo, GetInfoReturn, PageProxyId,
};
use crate::protocol::target;

#[derive(Debug)]
pub struct BrowserEventStream {
    connection: Connection,
    events: BrowserEvents,
}

impl BrowserEventStream {
    pub async fn next(&mut self) -> Result<Event, Error> {
        match self.events.recv().await {
            Some(event) => Ok(event),
            None => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }

    pub fn try_next(&mut self) -> Result<Option<Event>, Error> {
        match self.events.try_recv() {
            Ok(event) => Ok(event),
            Err(ChannelClosed) => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }
}

#[derive(Debug)]
pub struct PageEventStream {
    connection: Connection,
    events: PageEvents,
}

impl PageEventStream {
    pub async fn next(&mut self) -> Result<PageEvent, Error> {
        match self.events.recv().await {
            Some(event) => Ok(event),
            None => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }

    pub fn try_next(&mut self) -> Result<Option<PageEvent>, Error> {
        match self.events.try_recv() {
            Ok(event) => Ok(event),
            Err(ChannelClosed) => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }
}

#[derive(Debug)]
pub struct Browser {
    connection: Connection,
    events: Option<BrowserEvents>,
    info: GetInfoReturn,
    group: u32,
    profile: PathBuf,
    _owner: Owner,
}

impl Browser {
    pub async fn launch(executable: &Executable) -> Result<Self, Error> {
        Self::launch_with(executable, &LaunchOptions::default()).await
    }

    pub async fn launch_with(
        executable: &Executable,
        options: &LaunchOptions,
    ) -> Result<Self, Error> {
        let launched = process::launch(executable, options)?;
        let (connection, events) = Connection::start(
            launched.commands,
            launched.replies,
            launched.owner.teardown(),
            EVENT_BACKLOG_BYTES,
        );
        connection.call_browser(&Enable {}).await?;
        let info = connection.call_browser(&GetInfo {}).await?;
        Ok(Self {
            connection,
            events: Some(events),
            info,
            group: launched.group,
            profile: launched.profile,
            _owner: launched.owner,
        })
    }

    pub fn info(&self) -> &GetInfoReturn {
        &self.info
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
        self.connection.call_browser(&command).await
    }

    pub fn take_events(&mut self) -> Option<BrowserEventStream> {
        let events = self.events.take()?;
        Some(BrowserEventStream {
            connection: self.connection.clone(),
            events,
        })
    }

    pub async fn next_event(&mut self) -> Result<Event, Error> {
        let events = self.events.as_mut().ok_or(Error::Detached)?;
        match events.recv().await {
            Some(event) => Ok(event),
            None => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }

    pub fn claim_page(&self, proxy_id: &PageProxyId) -> Result<Page, Error> {
        self.claim_page_in_context(proxy_id, None)
    }

    pub fn discard_page(&self, proxy_id: &PageProxyId) {
        drop(self.connection.claim_page(proxy_id));
    }

    fn claim_page_in_context(
        &self,
        proxy_id: &PageProxyId,
        context_id: Option<ContextId>,
    ) -> Result<Page, Error> {
        let (events, targets) = self
            .connection
            .claim_page(proxy_id)
            .ok_or(Error::Detached)?;
        Ok(Page {
            connection: self.connection.clone(),
            proxy_id: proxy_id.clone(),
            context_id,
            targets,
            events: Some(events),
        })
    }

    pub async fn open_page(&self) -> Result<Page, Error> {
        let context_id = self
            .call(CreateContext::default())
            .await?
            .browser_context_id;
        let proxy_id = self
            .call(CreatePage {
                browser_context_id: Some(context_id.clone()),
            })
            .await?
            .page_proxy_id;
        let page = self.claim_page_in_context(&proxy_id, Some(context_id))?;
        let (target_id, paused) = page.wait_for_target().await?;
        if paused {
            page.call_proxy(target::Resume {
                target_id: target_id.as_str().to_owned(),
            })
            .await?;
        }
        Ok(page)
    }

    pub async fn navigate(
        &self,
        page: &Page,
        url: impl Into<String>,
    ) -> Result<Option<crate::protocol::network::LoaderId>, Error> {
        Ok(self
            .call(playwright::Navigate::new(
                url.into(),
                page.proxy_id().clone(),
            ))
            .await?
            .loader_id)
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.connection.end(Disconnect::Closed);
    }
}

#[derive(Debug)]
pub struct Page {
    connection: Connection,
    proxy_id: PageProxyId,
    context_id: Option<ContextId>,
    targets: watch::Receiver<TargetSnapshot>,
    events: Option<PageEvents>,
}

impl Page {
    pub fn proxy_id(&self) -> &PageProxyId {
        &self.proxy_id
    }

    pub fn context_id(&self) -> Option<&ContextId> {
        self.context_id.as_ref()
    }

    pub fn target_id(&self) -> Option<TargetId> {
        self.targets.borrow().active.clone()
    }

    pub fn provisional_target_id(&self) -> Option<TargetId> {
        self.targets.borrow().provisional.clone()
    }

    pub async fn wait_for_target(&self) -> Result<(TargetId, bool), Error> {
        let mut targets = self.targets.clone();
        let snapshot = targets
            .wait_for(|snapshot| snapshot.active.is_some())
            .await
            .map_err(|_| self.connection.ended().map_or(Error::Detached, Error::from))?;
        let target_id = snapshot.active.clone().ok_or(Error::NoTarget)?;
        Ok((target_id, snapshot.active_paused))
    }

    pub async fn call_proxy<C: Command<Scope = PageProxyScope>>(
        &self,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection.call_proxy(&self.proxy_id, &command).await
    }

    pub async fn call<C: Command<Scope = TargetScope>>(
        &self,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection
            .call_active_target(&self.proxy_id, &command)
            .await
    }

    pub async fn call_on_target<C: Command<Scope = TargetScope>>(
        &self,
        target_id: &TargetId,
        command: C,
    ) -> Result<C::Returns, Error> {
        self.connection
            .call_on_target(&self.proxy_id, target_id, &command)
            .await
    }

    pub fn take_events(&mut self) -> Option<PageEventStream> {
        let events = self.events.take()?;
        Some(PageEventStream {
            connection: self.connection.clone(),
            events,
        })
    }

    pub async fn next_event(&mut self) -> Result<PageEvent, Error> {
        let events = self.events.as_mut().ok_or(Error::Detached)?;
        match events.recv().await {
            Some(event) => Ok(event),
            None => Err(self.connection.ended().map_or(Error::Detached, Error::from)),
        }
    }

    pub async fn close(self) -> Result<(), Error> {
        let closed = self
            .connection
            .call_browser(&playwright::ClosePage::new(self.proxy_id.clone()))
            .await;
        let deleted = match &self.context_id {
            Some(context_id) => Some(
                self.connection
                    .call_browser(&playwright::DeleteContext {
                        browser_context_id: context_id.clone(),
                    })
                    .await,
            ),
            None => None,
        };
        closed?;
        if let Some(deleted) = deleted {
            deleted?;
        }
        Ok(())
    }
}
