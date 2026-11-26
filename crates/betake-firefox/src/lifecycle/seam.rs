use std::io;
use std::time::Duration;

use betake_profile_guard::{Clock, ProcessProbe, ProcessTable};

use crate::launch::LaunchError;
use crate::wire::command::Command;
use crate::wire::error::Outcome;
use crate::wire::json::Json;

pub trait Child {
    fn terminate(&mut self);
    fn wait(&mut self) -> impl Future<Output = io::Result<()>>;
}

pub trait Extension {
    fn is_open(&self) -> bool;
    fn send(
        &mut self,
        command: Command,
        limit: Duration,
    ) -> impl Future<Output = Result<Json, Outcome>>;
    fn close(&mut self) -> impl Future<Output = ()>;
}

pub struct Launched<C, E> {
    pub child: C,
    pub extension: E,
}

pub struct Unlaunched<C, E> {
    pub error: LaunchError,
    pub child: Option<C>,
    pub extension: Option<E>,
}

pub trait Shell {
    type Table: ProcessTable + Send + Sync + 'static;
    type Probe: ProcessProbe + Send + Sync + 'static;
    type Clock: Clock + Send + Sync + 'static;
    type Child: Child;
    type Extension: Extension;

    fn blocking<T, W>(&self, work: W) -> impl Future<Output = T> + 'static
    where
        T: Send + 'static,
        W: FnOnce() -> T + Send + 'static;

    fn within<F: Future>(
        &self,
        limit: Duration,
        work: F,
    ) -> impl Future<Output = Option<F::Output>>;

    #[expect(
        clippy::type_complexity,
        reason = "the launch hands back what it started on either side"
    )]
    fn launch(
        &mut self,
    ) -> impl Future<
        Output = Result<
            Launched<Self::Child, Self::Extension>,
            Unlaunched<Self::Child, Self::Extension>,
        >,
    >;
}
