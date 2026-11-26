use std::ffi::OsString;
use std::io;
use std::os::fd::{BorrowedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Command;

use command_fds::{CommandFdExt, FdMapping};

#[derive(Debug, Clone)]
pub struct SandboxedCommand<'a> {
    program: PathBuf,
    arguments: Vec<OsString>,
    descriptors: Vec<(RawFd, BorrowedFd<'a>)>,
}

impl<'a> SandboxedCommand<'a> {
    pub(crate) fn new(
        program: impl Into<PathBuf>,
        arguments: Vec<OsString>,
        descriptors: Vec<(RawFd, BorrowedFd<'a>)>,
    ) -> Self {
        Self {
            program: program.into(),
            arguments,
            descriptors,
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn arguments(&self) -> &[OsString] {
        &self.arguments
    }

    pub fn descriptors(&self) -> &[(RawFd, BorrowedFd<'a>)] {
        &self.descriptors
    }

    pub fn process(&self) -> io::Result<Command> {
        let mappings = self
            .descriptors
            .iter()
            .map(|(child_fd, descriptor)| {
                Ok(FdMapping {
                    parent_fd: descriptor.try_clone_to_owned()?,
                    child_fd: *child_fd,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut process = Command::new(&self.program);
        process
            .args(&self.arguments)
            .fd_mappings(mappings)
            .map_err(io::Error::other)?;
        Ok(process)
    }
}
