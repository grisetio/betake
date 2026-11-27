use std::ffi::OsString;
use std::io;
#[cfg(not(target_os = "linux"))]
use std::marker::PhantomData;
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "linux")]
use command_fds::{CommandFdExt, FdMapping};
#[cfg(target_os = "linux")]
use rustix::fs::{Mode, OFlags, open};

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy)]
pub enum Descriptor<'a> {
    Shared(BorrowedFd<'a>),
    ReadFromStart(BorrowedFd<'a>),
}

#[cfg(target_os = "linux")]
impl Descriptor<'_> {
    fn for_the_child(&self) -> io::Result<OwnedFd> {
        match self {
            Self::Shared(descriptor) => descriptor.try_clone_to_owned(),
            Self::ReadFromStart(descriptor) => open(
                format!("/proc/self/fd/{}", descriptor.as_raw_fd()),
                OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from),
        }
    }
}

#[cfg(target_os = "linux")]
impl AsFd for Descriptor<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Shared(descriptor) | Self::ReadFromStart(descriptor) => descriptor.as_fd(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SandboxedCommand<'a> {
    program: PathBuf,
    arguments: Vec<OsString>,
    #[cfg(target_os = "linux")]
    descriptors: Vec<(RawFd, Descriptor<'a>)>,
    #[cfg(not(target_os = "linux"))]
    _lifetime: PhantomData<&'a ()>,
}

impl SandboxedCommand<'static> {
    pub(crate) fn new(program: impl Into<PathBuf>, arguments: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            arguments,
            #[cfg(target_os = "linux")]
            descriptors: Vec::new(),
            #[cfg(not(target_os = "linux"))]
            _lifetime: PhantomData,
        }
    }
}

impl<'a> SandboxedCommand<'a> {
    #[cfg(target_os = "linux")]
    pub(crate) fn with_descriptors(
        program: impl Into<PathBuf>,
        arguments: Vec<OsString>,
        descriptors: Vec<(RawFd, Descriptor<'a>)>,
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

    #[cfg(target_os = "linux")]
    pub fn descriptors(&self) -> &[(RawFd, Descriptor<'a>)] {
        &self.descriptors
    }

    pub fn process(&self) -> io::Result<Command> {
        let mut process = Command::new(&self.program);
        process.args(&self.arguments);
        #[cfg(target_os = "linux")]
        {
            let mappings = self
                .descriptors
                .iter()
                .map(|(child_fd, descriptor)| {
                    Ok(FdMapping {
                        parent_fd: descriptor.for_the_child()?,
                        child_fd: *child_fd,
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            process.fd_mappings(mappings).map_err(io::Error::other)?;
        }
        Ok(process)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    mod linux {
        use std::fs::File;
        use std::io::{Read, Write};
        use std::os::fd::AsFd;

        use super::super::Descriptor;

        fn contents(mut file: File) -> Vec<u8> {
            let mut read = Vec::new();
            file.read_to_end(&mut read).unwrap();
            read
        }

        #[test]
        fn every_child_reads_a_filter_from_its_start() {
            let path = std::env::temp_dir().join(format!("bs-command-{}", std::process::id()));
            File::create(&path).unwrap().write_all(b"filter").unwrap();
            let file = File::open(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let filter = Descriptor::ReadFromStart(file.as_fd());
            for _ in 0..2 {
                assert_eq!(
                    contents(File::from(filter.for_the_child().unwrap())),
                    b"filter"
                );
            }
            let shared = Descriptor::Shared(file.as_fd());
            assert_eq!(
                contents(File::from(shared.for_the_child().unwrap())),
                b"filter"
            );
            assert_eq!(contents(File::from(shared.for_the_child().unwrap())), b"");
        }
    }
}
