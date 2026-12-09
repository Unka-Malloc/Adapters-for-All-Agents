use std::future::Future;
use tokio::runtime::{Builder, Handle, RuntimeFlavor};

/// Never block a current-thread runtime from within itself. A synchronous
/// caller without an executor owns a scoped one for just this operation.
pub(crate) fn drive<F: Future>(future: F) -> Option<F::Output> {
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            Some(tokio::task::block_in_place(|| handle.block_on(future)))
        }
        Ok(_) => None,
        Err(_) => {
            let rt = Builder::new_current_thread().enable_all().build().ok()?;
            let result = rt.block_on(future);
            // An in-progress shared login-shell capture is blocking work;
            // do not extend a caller's deadline waiting for it on shutdown.
            rt.shutdown_background();
            Some(result)
        }
    }
}
