//! Minimal `IClassFactory` used by both the automation object and the shell
//! extension. The creator callback receives the requested interface IID and
//! writes an interface pointer with one reference into `ppv`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::guid::*;

#[repr(C)]
pub struct IClassFactoryVtbl {
    pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub create_instance: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const Guid,
        *mut *mut c_void,
    ) -> Hresult,
    pub lock_server: unsafe extern "system" fn(*mut c_void, i32) -> Hresult,
}

pub type Creator = fn(&Guid, *mut *mut c_void) -> Hresult;

#[repr(C)]
pub struct ClassFactory {
    vtbl: *const IClassFactoryVtbl,
    refcount: AtomicU32,
    clsid: Guid,
    creator: Creator,
}

static FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    query_interface: factory_query_interface,
    add_ref: factory_add_ref,
    release: factory_release,
    create_instance: factory_create_instance,
    lock_server: factory_lock_server,
};

pub fn create_class_factory(clsid: Guid, creator: Creator) -> *mut c_void {
    let obj = Box::new(ClassFactory {
        vtbl: &FACTORY_VTBL,
        refcount: AtomicU32::new(1),
        clsid,
        creator,
    });
    Box::into_raw(obj) as *mut c_void
}

pub fn clsid_of_factory(this: *mut c_void) -> Guid {
    unsafe { (*(this as *const ClassFactory)).clsid }
}

unsafe fn factory_from(this: *mut c_void) -> &'static ClassFactory {
    &*(this as *const ClassFactory)
}

unsafe extern "system" fn factory_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if this.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = std::ptr::null_mut();
    if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_ICLASSFACTORY) {
        *ppv = this;
        factory_from(this).refcount.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn factory_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    factory_from(this).refcount.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn factory_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = factory_from(this);
    let prev = obj.refcount.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut ClassFactory));
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn factory_create_instance(
    this: *mut c_void,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if this.is_null() || ppv.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    *ppv = std::ptr::null_mut();
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let creator = factory_from(this).creator;
    creator(&*riid, ppv)
}

unsafe extern "system" fn factory_lock_server(_this: *mut c_void, _lock: i32) -> Hresult {
    S_OK
}
