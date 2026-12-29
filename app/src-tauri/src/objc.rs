//! What can go wrong in a framework of macOS, and only there: its exceptions, which would end the whole app.

use objc2::exception::{self, Exception};
use objc2_foundation::NSException;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// What `read` gives. None when it fails: the frameworks throw exceptions of Objective-C, which would end the whole app,
/// and the bindings panic over a nil that Apple's headers rule out. So it stands around everything that can fail alone.
/// `scope` is where the log puts the line.
pub fn careful<A>(scope: &str, what: &str, read: impl FnOnce() -> A) -> Option<A> {
    match catch_unwind(AssertUnwindSafe(|| exception::catch(AssertUnwindSafe(read)))) {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(exception)) => {
            crate::warn!(scope, "{what} failed: {}", kind(exception.as_deref()));
            None
        }
        // A panic writes its own line.
        Err(_) => None,
    }
}

/// The name of an exception. Its reason can quote what the framework was given, so the log does not get that.
fn kind(exception: Option<&Exception>) -> String {
    exception.and_then(|e| e.downcast_ref::<NSException>()).map_or_else(|| "unknown exception".into(), |e| e.name().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSArray, NSString};

    #[test]
    fn an_exception_is_told_by_its_name_alone() {
        let throws = || {
            let _ = NSArray::<NSString>::new().objectAtIndex(7);
        };
        let exception = exception::catch(throws).unwrap_err().unwrap();
        assert!(exception.to_string().contains("index 7"), "its reason is about the content: {exception}");
        assert_eq!(kind(Some(&exception)), "NSRangeException");
        assert_eq!(kind(None), "unknown exception");
        assert_eq!((careful("test", "a list", throws), careful("test", "nothing", || 3)), (None, Some(3)));
    }
}
