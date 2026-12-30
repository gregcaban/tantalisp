use std::cell::RefCell;
use std::ffi::c_void;

use super::LispValLayout;

unsafe extern "C" {
    fn tl_protected_call(body: extern "C" fn(*mut c_void), ctx: *mut c_void) -> i32;
    fn tl_raise() -> i32;
}

#[derive(Debug)]
pub struct Trapped;

/// Run `f`; a `trap` anywhere below it returns `Err(Trapped)` here instead.
/// `F: Copy` keeps owned state out of the frames a raise skips.
pub fn protected<T, F: FnOnce() -> T + Copy>(f: F) -> Result<T, Trapped> {
    struct Slot<F, T> {
        f: F,
        out: Option<T>,
    }
    extern "C" fn run<F: FnOnce() -> T + Copy, T>(ctx: *mut c_void) {
        let slot = unsafe { &mut *(ctx as *mut Slot<F, T>) };
        slot.out = Some((slot.f)());
    }
    let mut slot = Slot { f, out: None };
    let ctx = &mut slot as *mut Slot<F, T> as *mut c_void;
    let depth = prompt_depth();
    match unsafe { tl_protected_call(run::<F, T>, ctx) } {
        0 => Ok(slot.out.take().expect("protected body returned without a value")),
        _ => {
            truncate_prompts(depth);
            Err(Trapped)
        }
    }
}

thread_local! {
    static PROMPTS: RefCell<Vec<*mut LispValLayout>> = const { RefCell::new(Vec::new()) };
}

pub fn prompt_depth() -> usize {
    PROMPTS.with(|p| p.borrow().len())
}

/// Open a prompt for `tag`. Answers the depth to truncate to when it closes.
pub fn push_prompt(tag: *mut LispValLayout) -> usize {
    super::lisp_val_incref(tag);
    PROMPTS.with(|p| {
        let mut p = p.borrow_mut();
        p.push(tag);
        p.len() - 1
    })
}

pub fn truncate_prompts(depth: usize) {
    let closed: Vec<_> = PROMPTS.with(|p| {
        let mut p = p.borrow_mut();
        if p.len() > depth { p.split_off(depth) } else { Vec::new() }
    });
    for tag in closed {
        super::lisp_val_decref(tag);
    }
}

pub fn has_prompt(tag: *mut LispValLayout) -> bool {
    PROMPTS.with(|p| p.borrow().iter().any(|open| super::lisp_val_equal(*open, tag)))
}

/// The open prompts, taken away: code run from here on sees none of them.
/// `restore_prompts` puts them back.
pub fn hide_prompts() -> Vec<*mut LispValLayout> {
    PROMPTS.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

pub fn restore_prompts(hidden: Vec<*mut LispValLayout>) {
    truncate_prompts(0);
    PROMPTS.with(|p| *p.borrow_mut() = hidden);
}

/// Abandon the form: control returns to the nearest `protected`. Returns only
/// when there is none (a helper driven directly from a unit test).
pub fn raise() {
    unsafe {
        tl_raise();
    }
}

pub fn trap(msg: String) {
    trap_kind("runtime", msg);
}

pub fn trap_kind(kind: &str, msg: String) {
    super::set_trap_if_unset(kind, msg);
    raise();
}

pub fn fail<T>(msg: String) -> Result<T, Trapped> {
    fail_kind("runtime", msg)
}

pub fn fail_kind<T>(kind: &str, msg: String) -> Result<T, Trapped> {
    super::set_trap_if_unset(kind, msg);
    Err(Trapped)
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_self() -> *mut c_void;
    fn pthread_get_stackaddr_np(thread: *mut c_void) -> *mut c_void;
    fn pthread_get_stacksize_np(thread: *mut c_void) -> usize;
}

/// The lowest address this thread's stack may reach, plus a margin for the
/// frames between two checks. Zero when the platform does not say.
fn stack_floor() -> usize {
    const MARGIN: usize = 256 * 1024;
    #[cfg(target_os = "macos")]
    {
        let (top, size) = unsafe {
            let me = pthread_self();
            (pthread_get_stackaddr_np(me) as usize, pthread_get_stacksize_np(me))
        };
        if size > 2 * MARGIN {
            return top - size + MARGIN;
        }
        0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = MARGIN;
        0
    }
}

thread_local! {
    static STACK_FLOOR: usize = stack_floor();
}

/// Called on the dynamic call paths: a call chain that has nearly used the
/// stack is an ordinary trap instead of a dead process.
pub fn check_stack_depth() -> Result<(), Trapped> {
    let here = 0u8;
    let sp = &here as *const u8 as usize;
    if sp < STACK_FLOOR.with(|f| *f) {
        return fail_kind("stack-depth", concat!(
            "stack depth exceeded: calls are nested too deeply. Lazy views stacked on one another ",
            "(a loop that keeps wrapping its accumulator in concat, filter or map) step one inside ",
            "the next; (doall ...) at each step realizes the sequence instead").to_string());
    }
    Ok(())
}
