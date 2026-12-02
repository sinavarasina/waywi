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
pub(crate) struct FrameSharedFn<Arg, Out> {
    data: NonNull<u8>,
    vtable: *const SharedFnVTable<Arg, Out>,
}

impl<Arg: 'static, Out: 'static> FrameSharedFn<Arg, Out> {
    pub(crate) fn new<F>(func: F) -> Self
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
            std::mem::forget(func);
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
        let raw = NonNull::new(Rc::into_raw(rc) as *mut u8).expect("Rc::into_raw non-null");

        unsafe fn call_rc<F: Fn(Arg) -> Out, Arg, Out>(ptr: NonNull<u8>, arg: Arg) -> Out {
            // SAFETY: `ptr` comes from `Rc::into_raw`.
            let f = unsafe { &*ptr.cast::<F>().as_ptr() };
            f(arg)
        }
        unsafe fn clone_rc<F>(ptr: NonNull<u8>) -> NonNull<u8> {
            // SAFETY: Increment Rc count without dropping original.
            unsafe {
                Rc::increment_strong_count(ptr.cast::<F>().as_ptr());
            }
            ptr
        }
        unsafe fn drop_rc<F>(ptr: NonNull<u8>) {
            // SAFETY: Reconstruct and drop one `Rc<F>` handle.
            unsafe {
                drop(Rc::from_raw(ptr.cast::<F>().as_ptr()));
            }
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
    pub(crate) fn call(&self, arg: Arg) -> Out {
        // SAFETY: `self.vtable` points to a `'static` const `SharedFnVTable` matching `F`.
        unsafe { ((*self.vtable).call)(self.data, arg) }
    }
}

impl<Arg, Out> Clone for FrameSharedFn<Arg, Out> {
    #[inline]
    fn clone(&self) -> Self {
        // SAFETY: `self.vtable` points to a `'static` const `SharedFnVTable` matching `self.data`.
        let data = unsafe { ((*self.vtable).clone_fn)(self.data) };
        Self {
            data,
            vtable: self.vtable,
        }
    }
}

impl<Arg, Out> Drop for FrameSharedFn<Arg, Out> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: `self.vtable` points to a `'static` const `SharedFnVTable` matching `self.data`.
        unsafe {
            ((*self.vtable).drop_fn)(self.data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FrameSharedFn;

    #[test]
    fn frame_shared_fn_is_two_pointers_wide() {
        assert_eq!(
            size_of::<FrameSharedFn<u32, u32>>(),
            2 * size_of::<usize>()
        );
    }
}
