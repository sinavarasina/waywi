//! Compact 16-byte reference-counted closure handle with a zero-allocation ZST fast path
//! that avoids pinning transient frame-arena slabs.

use std::fmt;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::rc::Rc;

struct SharedFnVTable<Arg, Out> {
    call: unsafe fn(NonNull<u8>, Arg) -> Out,
    clone_fn: unsafe fn(NonNull<u8>) -> NonNull<u8>,
    drop_fn: unsafe fn(NonNull<u8>),
}

/// Compact 16-byte reference-counted closure / mapper handle using a static vtable for
/// non-capturing ZST closures (`size_of::<F>() == 0 && !needs_drop::<F>()`) and `Rc<F>` for
/// capturing closures so retained nodes never pin per-frame bump arena slabs.
pub struct FrameSharedFn<Arg, Out> {
    data: NonNull<u8>,
    vtable: *const SharedFnVTable<Arg, Out>,
}

const _: () = {
    assert!(size_of::<FrameSharedFn<u32, u32>>() == 2 * size_of::<usize>());
};

impl<Arg, Out> fmt::Debug for FrameSharedFn<Arg, Out> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FrameSharedFn(..)")
    }
}

impl<Arg: 'static, Out: 'static> FrameSharedFn<Arg, Out> {
    #[must_use]
    pub fn new<F>(func: F) -> Self
    where
        F: Fn(Arg) -> Out + 'static,
    {
        if size_of::<F>() == 0 && !std::mem::needs_drop::<F>() {
            unsafe fn call_zst<F: Fn(Arg) -> Out, Arg, Out>(_ptr: NonNull<u8>, arg: Arg) -> Out {
                // SAFETY: `F` is a zero-sized type; `NonNull::dangling()` is aligned and valid
                // to dereference without reading memory.
                let f = unsafe { &*(NonNull::<F>::dangling().as_ptr()) };
                f(arg)
            }
            unsafe fn clone_zst(ptr: NonNull<u8>) -> NonNull<u8> {
                ptr
            }
            unsafe fn drop_zst(_ptr: NonNull<u8>) {
                // `!needs_drop::<F>()` was checked at construction; nothing to drop on clones.
            }
            // `!needs_drop::<F>()` holds, so wrapping in `ManuallyDrop` consumes `func` cleanly
            // without running any destructor or invoking `mem::forget`.
            let _zst = ManuallyDrop::new(func);
            let vtable: &'static SharedFnVTable<Arg, Out> = const {
                &SharedFnVTable {
                    call: call_zst::<F, Arg, Out>,
                    clone_fn: clone_zst,
                    drop_fn: drop_zst,
                }
            };
            return Self {
                data: NonNull::dangling(),
                vtable,
            };
        }

        let rc = Rc::new(func);
        let raw = NonNull::new(Rc::into_raw(rc).cast_mut().cast::<u8>())
            .expect("Rc::into_raw always yields a non-null pointer");

        unsafe fn call_rc<F: Fn(Arg) -> Out, Arg, Out>(ptr: NonNull<u8>, arg: Arg) -> Out {
            // SAFETY: `ptr` comes from `Rc::into_raw` for `F` and remains live during `&self`.
            let f = unsafe { &*ptr.cast::<F>().as_ptr() };
            f(arg)
        }
        unsafe fn clone_rc<F>(ptr: NonNull<u8>) -> NonNull<u8> {
            // SAFETY: `ptr` comes from `Rc::into_raw` for `F`; increment refcount without drop.
            unsafe {
                Rc::increment_strong_count(ptr.cast::<F>().as_ptr());
            }
            ptr
        }
        unsafe fn drop_rc<F>(ptr: NonNull<u8>) {
            // SAFETY: `ptr` owns one strong `Rc<F>` reference created via `into_raw`/`increment_strong_count`.
            let rc = unsafe { Rc::from_raw(ptr.cast::<F>().as_ptr()) };
            drop(rc);
        }

        let vtable: &'static SharedFnVTable<Arg, Out> = const {
            &SharedFnVTable {
                call: call_rc::<F, Arg, Out>,
                clone_fn: clone_rc::<F>,
                drop_fn: drop_rc::<F>,
            }
        };
        Self { data: raw, vtable }
    }
}

impl<Arg, Out> FrameSharedFn<Arg, Out> {
    #[inline]
    pub fn call(&self, arg: Arg) -> Out {
        // SAFETY: `self.vtable` points to a `'static` const `SharedFnVTable` matching `self.data`.
        let call_fn = unsafe { (*self.vtable).call };
        // SAFETY: `call_fn` matches the concrete closure representation stored in `self.data`.
        unsafe { call_fn(self.data, arg) }
    }
}

impl<Arg, Out> Clone for FrameSharedFn<Arg, Out> {
    #[inline]
    fn clone(&self) -> Self {
        // SAFETY: `self.vtable` points to a `'static` const `SharedFnVTable`.
        let clone_fn = unsafe { (*self.vtable).clone_fn };
        // SAFETY: `clone_fn` matches the concrete closure representation stored in `self.data`.
        let data = unsafe { clone_fn(self.data) };
        Self {
            data,
            vtable: self.vtable,
        }
    }
}

impl<Arg, Out> Drop for FrameSharedFn<Arg, Out> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: `self.vtable` points to a `'static` const `SharedFnVTable`.
        let drop_fn = unsafe { (*self.vtable).drop_fn };
        // SAFETY: `drop_fn` matches the concrete closure representation stored in `self.data`.
        unsafe {
            drop_fn(self.data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FrameSharedFn;

    #[test]
    fn frame_shared_fn_is_two_pointers_wide_and_runs_under_miri() {
        assert_eq!(size_of::<FrameSharedFn<u32, u32>>(), 2 * size_of::<usize>());
        let zst = FrameSharedFn::new(|x: u32| x * 2);
        let zst_clone = zst.clone();
        assert_eq!(zst.call(20), 40);
        assert_eq!(zst_clone.call(21), 42);

        let captured = String::from("hello ");
        let cap = FrameSharedFn::new(move |s: &str| format!("{captured}{s}"));
        let cloned = cap.clone();
        assert_eq!(cap.call("waywi"), "hello waywi");
        assert_eq!(cloned.call("world"), "hello world");
    }
}
