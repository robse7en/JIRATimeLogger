//! One running copy per user: a second launch asks the first to show its window, then exits.

use std::io::{self, BufRead, BufReader, Write};
use std::thread;

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, ListenerOptions, Name, Stream, prelude::*,
};

/// The message a second launch sends.
const SHOW: &str = "show";

/// The result of trying to become the running copy.
pub enum Claim {
    /// This is the only copy. Keep it alive for as long as the app runs.
    Primary,
    /// Another copy is running and has been asked to show its window. Exit now.
    AlreadyRunning,
}

/// Makes sure only one copy of the app runs for each user.
pub trait SingleInstance: Send + Sync {
    /// Becomes the running copy, or tells the running copy to show itself.
    /// `on_activate` runs (on a background thread) each time a later launch asks to be shown.
    fn claim(&self, on_activate: Box<dyn Fn() + Send>) -> io::Result<Claim>;
}

/// [`SingleInstance`] over a local socket: a named pipe on Windows, a Unix socket elsewhere.
pub struct LocalSocketInstance {
    id: String,
}

impl LocalSocketInstance {
    /// `app_id` names the app (letters, digits and dashes). The user name is added, so two
    /// people signed in to one machine each get their own copy.
    pub fn new(app_id: &str) -> Self {
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_default();
        let user: String = user
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        Self {
            id: format!("{app_id}-{user}.sock"),
        }
    }

    fn name(&self) -> io::Result<Name<'static>> {
        if GenericNamespaced::is_supported() {
            self.id.clone().to_ns_name::<GenericNamespaced>()
        } else {
            std::env::temp_dir()
                .join(&self.id)
                .to_fs_name::<GenericFilePath>()
                .map(|name| name.into_owned())
        }
    }

    fn ask_running_copy_to_show(&self) -> io::Result<()> {
        let mut stream = Stream::connect(self.name()?)?;
        stream.write_all(format!("{SHOW}\n").as_bytes())?;
        Ok(())
    }
}

impl SingleInstance for LocalSocketInstance {
    fn claim(&self, on_activate: Box<dyn Fn() + Send>) -> io::Result<Claim> {
        if self.ask_running_copy_to_show().is_ok() {
            return Ok(Claim::AlreadyRunning);
        }
        let listener = match ListenerOptions::new()
            .name(self.name()?)
            // A socket file left by a crash (only on platforms that use files) is reused.
            .try_overwrite(true)
            .create_sync()
        {
            Ok(listener) => listener,
            // Two copies started at the same moment and the other won.
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                return Ok(Claim::AlreadyRunning);
            }
            Err(error) => return Err(error),
        };
        thread::Builder::new()
            .name("jtl-single-instance".into())
            .spawn(move || {
                for connection in listener.incoming().filter_map(Result::ok) {
                    let mut line = String::new();
                    if BufReader::new(connection).read_line(&mut line).is_ok()
                        && line.trim() == SHOW
                    {
                        on_activate();
                    }
                }
            })?;
        Ok(Claim::Primary)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_second_launch_is_turned_away_and_shows_the_first() {
        // A unique ID, so this test never meets a real running copy.
        let id = format!("jtl-test-{}", std::process::id());
        let (shown, was_shown) = mpsc::channel();
        let first = LocalSocketInstance::new(&id)
            .claim(Box::new(move || {
                let _ = shown.send(());
            }))
            .unwrap();
        assert!(matches!(first, Claim::Primary));

        let second = LocalSocketInstance::new(&id)
            .claim(Box::new(|| {}))
            .unwrap();

        assert!(matches!(second, Claim::AlreadyRunning));
        assert!(was_shown.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
