use std::ffi::c_void;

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
    match unsafe { tl_protected_call(run::<F, T>, ctx) } {
        0 => Ok(slot.out.take().expect("protected body returned without a value")),
        _ => Err(Trapped),
    }
}

/// Abandon the form: control returns to the nearest `protected`. Returns only
/// when there is none (a helper driven directly from a unit test).
pub fn raise() {
    unsafe {
        tl_raise();
    }
}

pub fn trap(msg: String) {
    super::set_runtime_error_if_unset(msg);
    raise();
}

pub fn fail<T>(msg: String) -> Result<T, Trapped> {
    super::set_runtime_error_if_unset(msg);
    Err(Trapped)
}
