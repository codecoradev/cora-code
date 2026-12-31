pub mod install;
pub mod template;

pub use install::*;

/// Shown when the hook is installed, by `cora hook install` and `cora init`.
pub const WHAT_THE_HOOK_DOES: &str = "   \
Before each commit the hook accepts a staged diff an agent already judged (`cora hook verify`),
   otherwise it runs `cora review --staged --ci --severity major`.";
