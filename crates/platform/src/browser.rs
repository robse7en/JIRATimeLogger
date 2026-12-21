//! Opening links in the user's default browser.

use std::io;

/// Opens a URL outside the app.
pub trait UrlOpener: Send + Sync {
    /// Opens `url` in the default browser without waiting for it.
    fn open_url(&self, url: &str) -> io::Result<()>;
}

/// [`UrlOpener`] using the OS's default handler.
pub struct SystemUrlOpener;

impl UrlOpener for SystemUrlOpener {
    fn open_url(&self, url: &str) -> io::Result<()> {
        open::that_detached(url)
    }
}
