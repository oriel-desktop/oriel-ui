//! What can keep the library from showing a window or drawing a picture.
//! Everything else it does cannot fail: what goes wrong while a program
//! runs is either its own mistake (a panic) or one of these, which ends
//! `App::run` or what drew a picture.

use std::fmt;
use std::path::PathBuf;

use ash::vk;

/// Why a window could not be shown, or a picture drawn or written. Each
/// kind is one thing a program might do otherwise, so that one with no
/// compositor or no device can tell that apart from the rest.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// There is no compositor to connect to.
    Connect(std::io::Error),
    /// The connection to the compositor failed after it was made.
    Wayland(Box<dyn std::error::Error + Send + Sync>),
    /// The Vulkan loader (`libvulkan.so`) could not be loaded.
    Loader(ash::LoadingError),
    /// A Vulkan call failed: `call` is its name where that was said, and
    /// empty where not.
    Vulkan {
        call: &'static str,
        code: vk::Result,
    },
    /// What the library needs is not there: a protocol of the compositor's,
    /// a screen by the name given, or a device or format that will do.
    Missing(String),
    /// A call to the system failed; `what` says what it was for.
    Io {
        what: &'static str,
        error: std::io::Error,
    },
    /// A picture could not be written to `path`.
    Save {
        path: PathBuf,
        error: ::image::ImageError,
    },
}

/// What may go wrong, as the library's calls that can fail return it.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// What a failed Vulkan call is called, for `map_err`.
    pub(crate) fn vk(call: &'static str) -> impl FnOnce(vk::Result) -> Error {
        move |code| Error::Vulkan { call, code }
    }

    pub(crate) fn io(what: &'static str) -> impl FnOnce(std::io::Error) -> Error {
        move |error| Error::Io { what, error }
    }

    pub(crate) fn missing(what: impl Into<String>) -> Error {
        Error::Missing(what.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Connect(e) => write!(f, "cannot connect to the Wayland compositor: {e}"),
            Error::Wayland(e) => write!(f, "the connection to the compositor failed: {e}"),
            Error::Loader(e) => write!(f, "cannot load libvulkan.so: {e}"),
            Error::Vulkan { call: "", code } => write!(f, "Vulkan: {code}"),
            Error::Vulkan { call, code } => write!(f, "{call}: {code}"),
            Error::Missing(what) => f.write_str(what),
            Error::Io { what, error } => write!(f, "{what}: {error}"),
            Error::Save { path, error } => write!(f, "writing {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Connect(e) => Some(e),
            Error::Wayland(e) => Some(&**e),
            Error::Loader(e) => Some(e),
            Error::Vulkan { code, .. } => Some(code),
            Error::Missing(_) => None,
            Error::Io { error, .. } => Some(error),
            Error::Save { error, .. } => Some(error),
        }
    }
}

/// A Vulkan call whose name was not said where it failed.
impl From<vk::Result> for Error {
    fn from(code: vk::Result) -> Self {
        Error::Vulkan { call: "", code }
    }
}

impl From<wire::ConnectionError> for Error {
    fn from(e: wire::ConnectionError) -> Self {
        Error::Wayland(Box::new(e))
    }
}
