//! Watch the config on the main queue. Reopen after each burst of writes so
//! editors that save by replacing the file do not leave us watching an old inode.
use block2::RcBlock;
use dispatch2::{DispatchObject, DispatchQueue, DispatchRetained, DispatchSource,
    _dispatch_source_type_vnode, dispatch_source_vnode_flags_t as Event};
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;

thread_local! {
    static WATCH: RefCell<Option<DispatchRetained<DispatchSource>>> = const { RefCell::new(None) };
}

fn schedule_reload(delay: Duration) {
    if let Some(previous) = WATCH.take() { previous.cancel(); }
    let _ = DispatchQueue::main().after(delay.try_into().unwrap(), crate::reload_config);
}

fn read_and_watch(path: &Path) -> io::Result<String> {
    let file = std::sync::Arc::new(File::open(path)?);
    let events = Event::DISPATCH_VNODE_WRITE.0 | Event::DISPATCH_VNODE_RENAME.0
        | Event::DISPATCH_VNODE_DELETE.0 | Event::DISPATCH_VNODE_REVOKE.0;
    let changed = RcBlock::new(|| schedule_reload(Duration::from_millis(80)));
    let fd = file.as_raw_fd();
    let held = file.clone();
    // The cancellation block retains the file until Dispatch releases the fd.
    let keep_alive = RcBlock::new(move || { let _ = &held; });
    // SAFETY: the vnode source uses an open descriptor; Dispatch copies both
    // blocks and delivers all notifications serially on the AppKit main queue.
    let source = unsafe {
        let source = DispatchSource::new(
            (&raw const _dispatch_source_type_vnode).cast_mut(), fd as usize, events as usize,
            Some(DispatchQueue::main()),
        );
        source.set_event_handler_with_block(RcBlock::as_ptr(&changed));
        source.set_cancel_handler_with_block(RcBlock::as_ptr(&keep_alive));
        source.activate();
        source
    };
    WATCH.set(Some(source));
    let mut text = String::new();
    (&*file).read_to_string(&mut text)?;
    Ok(text)
}

pub fn read_config() -> Option<String> {
    match read_and_watch(&crate::config::ensure()) {
        Ok(text) => Some(text),
        Err(e) => {
            log!("cannot read config, keeping existing shortcuts: {e}");
            schedule_reload(Duration::from_secs(5));
            None
        }
    }
}
