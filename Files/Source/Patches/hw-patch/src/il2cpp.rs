//! Dynamic IL2CPP C API resolver for `GameAssembly.dll` (zero hardcoded RVAs).

use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::null_mut;

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

pub type Il2CppDomain = c_void;
pub type Il2CppAssembly = c_void;
pub type Il2CppImage = c_void;
pub type Il2CppClass = c_void;
pub type Il2CppMethodInfo = c_void;
pub type Il2CppFieldInfo = c_void;
pub type Il2CppString = c_void;
pub type Il2CppThread = c_void;

#[derive(Clone, Copy)]
pub struct Il2CppApi {
    pub domain_get: unsafe extern "C" fn() -> *mut Il2CppDomain,
    pub domain_get_assemblies: unsafe extern "C" fn(*mut Il2CppDomain, *mut usize) -> *const *mut Il2CppAssembly,
    pub assembly_get_image: unsafe extern "C" fn(*mut Il2CppAssembly) -> *const Il2CppImage,
    pub image_get_name: unsafe extern "C" fn(*const Il2CppImage) -> *const c_char,
    pub image_get_class_count: unsafe extern "C" fn(*const Il2CppImage) -> usize,
    pub image_get_class: unsafe extern "C" fn(*const Il2CppImage, usize) -> *mut Il2CppClass,
    pub class_from_name: unsafe extern "C" fn(*const Il2CppImage, *const c_char, *const c_char) -> *mut Il2CppClass,
    pub class_get_name: unsafe extern "C" fn(*mut Il2CppClass) -> *const c_char,
    pub class_get_namespace: unsafe extern "C" fn(*mut Il2CppClass) -> *const c_char,
    pub class_get_declaring_type: unsafe extern "C" fn(*mut Il2CppClass) -> *mut Il2CppClass,
    pub class_get_parent: unsafe extern "C" fn(*mut Il2CppClass) -> *mut Il2CppClass,
    pub class_get_type: unsafe extern "C" fn(*mut Il2CppClass) -> *const c_void,
    pub type_get_object: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    pub class_get_method_from_name:
        unsafe extern "C" fn(*mut Il2CppClass, *const c_char, i32) -> *const Il2CppMethodInfo,
    pub class_get_methods: unsafe extern "C" fn(*mut Il2CppClass, *mut *mut c_void) -> *const Il2CppMethodInfo,
    pub method_get_param: unsafe extern "C" fn(*const Il2CppMethodInfo, u32) -> *const c_void,
    pub type_get_class: unsafe extern "C" fn(*const c_void) -> *mut Il2CppClass,
    pub method_get_name: unsafe extern "C" fn(*const Il2CppMethodInfo) -> *const c_char,
    pub class_get_field_from_name: unsafe extern "C" fn(*mut Il2CppClass, *const c_char) -> *mut Il2CppFieldInfo,
    pub field_get_offset: unsafe extern "C" fn(*mut Il2CppFieldInfo) -> usize,
    pub field_static_get_value: unsafe extern "C" fn(*mut Il2CppFieldInfo, *mut c_void),
    pub field_static_set_value: unsafe extern "C" fn(*mut Il2CppFieldInfo, *mut c_void),
    pub runtime_class_init: unsafe extern "C" fn(*mut Il2CppClass),
    pub object_new: unsafe extern "C" fn(*mut Il2CppClass) -> *mut c_void,
    pub string_new: unsafe extern "C" fn(*const c_char) -> *mut Il2CppString,
    pub runtime_invoke:
        unsafe extern "C" fn(*const Il2CppMethodInfo, *mut c_void, *mut *mut c_void, *mut *mut c_void) -> *mut c_void,
    pub thread_attach: unsafe extern "C" fn(*mut Il2CppDomain) -> *mut Il2CppThread,
    pub thread_detach: unsafe extern "C" fn(*mut Il2CppThread),
    /// Finds a function of the engine itself by its name in C#.
    pub resolve_icall: Option<unsafe extern "C" fn(*const c_char) -> *mut c_void>,
}

unsafe fn get_sym<T>(hmod: HMODULE, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let fp = GetProcAddress(hmod, PCSTR(cname.as_ptr() as *const u8))?;
    Some(std::mem::transmute_copy(&fp))
}

impl Il2CppApi {
    pub unsafe fn try_resolve() -> Option<Self> {
        let wide: Vec<u16> = "GameAssembly.dll\0".encode_utf16().collect();
        let hmod = GetModuleHandleW(PCWSTR(wide.as_ptr())).ok()?;
        if hmod.is_invalid() {
            return None;
        }
        Some(Self {
            domain_get: get_sym(hmod, "il2cpp_domain_get")?,
            domain_get_assemblies: get_sym(hmod, "il2cpp_domain_get_assemblies")?,
            assembly_get_image: get_sym(hmod, "il2cpp_assembly_get_image")?,
            image_get_name: get_sym(hmod, "il2cpp_image_get_name")?,
            image_get_class_count: get_sym(hmod, "il2cpp_image_get_class_count")?,
            image_get_class: get_sym(hmod, "il2cpp_image_get_class")?,
            class_from_name: get_sym(hmod, "il2cpp_class_from_name")?,
            class_get_name: get_sym(hmod, "il2cpp_class_get_name")?,
            class_get_namespace: get_sym(hmod, "il2cpp_class_get_namespace")?,
            class_get_declaring_type: get_sym(hmod, "il2cpp_class_get_declaring_type")?,
            class_get_parent: get_sym(hmod, "il2cpp_class_get_parent")?,
            class_get_type: get_sym(hmod, "il2cpp_class_get_type")?,
            type_get_object: get_sym(hmod, "il2cpp_type_get_object")?,
            class_get_method_from_name: get_sym(hmod, "il2cpp_class_get_method_from_name")?,
            class_get_methods: get_sym(hmod, "il2cpp_class_get_methods")?,
            method_get_param: get_sym(hmod, "il2cpp_method_get_param")?,
            type_get_class: get_sym(hmod, "il2cpp_class_from_type")?,
            method_get_name: get_sym(hmod, "il2cpp_method_get_name")?,
            class_get_field_from_name: get_sym(hmod, "il2cpp_class_get_field_from_name")?,
            field_get_offset: get_sym(hmod, "il2cpp_field_get_offset")?,
            field_static_get_value: get_sym(hmod, "il2cpp_field_static_get_value")?,
            field_static_set_value: get_sym(hmod, "il2cpp_field_static_set_value")?,
            runtime_class_init: get_sym(hmod, "il2cpp_runtime_class_init")?,
            object_new: get_sym(hmod, "il2cpp_object_new")?,
            string_new: get_sym(hmod, "il2cpp_string_new")?,
            runtime_invoke: get_sym(hmod, "il2cpp_runtime_invoke")?,
            thread_attach: get_sym(hmod, "il2cpp_thread_attach")?,
            thread_detach: get_sym(hmod, "il2cpp_thread_detach")?,
            resolve_icall: get_sym(hmod, "il2cpp_resolve_icall"),
        })
    }

    pub unsafe fn ready_domain(&self) -> Option<*mut Il2CppDomain> {
        let dom = (self.domain_get)();
        if dom.is_null() {
            return None;
        }
        let mut count: usize = 0;
        let asms = (self.domain_get_assemblies)(dom, &mut count);
        if asms.is_null() || count == 0 {
            return None;
        }
        Some(dom)
    }

    pub unsafe fn with_thread<R>(&self, dom: *mut Il2CppDomain, f: impl FnOnce() -> R) -> Option<R> {
        let th = (self.thread_attach)(dom);
        if th.is_null() {
            return None;
        }
        let res = f();
        (self.thread_detach)(th);
        Some(res)
    }

    pub unsafe fn find_image(&self, dom: *mut Il2CppDomain, target_name: &str) -> Option<*const Il2CppImage> {
        let mut count: usize = 0;
        let asms = (self.domain_get_assemblies)(dom, &mut count);
        if asms.is_null() {
            return None;
        }
        for i in 0..count {
            let asm = *asms.add(i);
            if asm.is_null() {
                continue;
            }
            let img = (self.assembly_get_image)(asm);
            if img.is_null() {
                continue;
            }
            let nptr = (self.image_get_name)(img);
            if !nptr.is_null() {
                if let Ok(name) = CStr::from_ptr(nptr).to_str() {
                    if name == target_name {
                        return Some(img);
                    }
                }
            }
        }
        None
    }

    pub unsafe fn find_class(
        &self,
        dom: *mut Il2CppDomain,
        preferred_img: &str,
        ns: &str,
        cls_name: &str,
    ) -> Option<*mut Il2CppClass> {
        let c_ns = CString::new(ns).ok()?;
        let c_cls = CString::new(cls_name).ok()?;
        if let Some(img) = self.find_image(dom, preferred_img) {
            let k = (self.class_from_name)(img, c_ns.as_ptr(), c_cls.as_ptr());
            if !k.is_null() {
                return Some(k);
            }
        }
        // Fallback: scan all loaded images
        let mut count: usize = 0;
        let asms = (self.domain_get_assemblies)(dom, &mut count);
        if asms.is_null() {
            return None;
        }
        for i in 0..count {
            let img = (self.assembly_get_image)(*asms.add(i));
            if img.is_null() {
                continue;
            }
            let k = (self.class_from_name)(img, c_ns.as_ptr(), c_cls.as_ptr());
            if !k.is_null() {
                return Some(k);
            }
        }
        None
    }

    pub unsafe fn find_nested_class(
        &self,
        dom: *mut Il2CppDomain,
        img_name: &str,
        declaring_name: &str,
        nested_name: &str,
    ) -> Option<*mut Il2CppClass> {
        let img = self.find_image(dom, img_name)?;
        let count = (self.image_get_class_count)(img);
        for i in 0..count {
            let k = (self.image_get_class)(img, i);
            if k.is_null() {
                continue;
            }
            let np = (self.class_get_name)(k);
            if np.is_null() {
                continue;
            }
            if CStr::from_ptr(np).to_str().ok() != Some(nested_name) {
                continue;
            }
            let decl = (self.class_get_declaring_type)(k);
            if decl.is_null() {
                continue;
            }
            let dp = (self.class_get_name)(decl);
            if !dp.is_null() && CStr::from_ptr(dp).to_str().ok() == Some(declaring_name) {
                return Some(k);
            }
        }
        None
    }

    /// Returns `(MethodInfo*, fn_ptr)` for exact `(name, param_count)`.
    pub unsafe fn find_method(
        &self,
        klass: *mut Il2CppClass,
        name: &str,
        param_count: i32,
    ) -> Option<(*const Il2CppMethodInfo, *mut c_void)> {
        let cname = CString::new(name).ok()?;
        let mi = (self.class_get_method_from_name)(klass, cname.as_ptr(), param_count);
        if mi.is_null() {
            return None;
        }
        let fn_ptr = *(mi as *const *mut c_void);
        if fn_ptr.is_null() {
            return None;
        }
        Some((mi, fn_ptr))
    }

    /// The one of several methods with this name whose first parameters are of these classes.
    pub unsafe fn find_overload(
        &self,
        class: *mut Il2CppClass,
        name: &str,
        first: &[&str],
    ) -> Option<*const Il2CppMethodInfo> {
        let is_wanted = |method| {
            first.iter().enumerate().all(|(i, wanted)| {
                let kind = (self.method_get_param)(method, i as u32);
                let class = if kind.is_null() { null_mut() } else { (self.type_get_class)(kind) };
                !class.is_null() && CStr::from_ptr((self.class_get_name)(class)).to_bytes() == wanted.as_bytes()
            })
        };
        self.find_methods_any_arity(class, name).into_iter().map(|(method, _)| method).find(|m| is_wanted(*m))
    }

    /// Returns all method code pointers matching `name` regardless of arity.
    pub unsafe fn find_methods_any_arity(
        &self,
        klass: *mut Il2CppClass,
        name: &str,
    ) -> Vec<(*const Il2CppMethodInfo, *mut c_void)> {
        let mut out = Vec::new();
        let mut iter: *mut c_void = null_mut();
        loop {
            let mi = (self.class_get_methods)(klass, &mut iter);
            if mi.is_null() {
                break;
            }
            let np = (self.method_get_name)(mi);
            if !np.is_null() && CStr::from_ptr(np).to_str().ok() == Some(name) {
                let fn_ptr = *(mi as *const *mut c_void);
                if !fn_ptr.is_null() {
                    out.push((mi, fn_ptr));
                }
            }
        }
        out
    }

    /// Walk `klass` and its parent chain to resolve a field's byte offset.
    pub unsafe fn find_field_offset(&self, mut klass: *mut Il2CppClass, field_name: &str) -> Option<usize> {
        let cname = CString::new(field_name).ok()?;
        let mut depth = 0;
        while !klass.is_null() && depth < 16 {
            let f = (self.class_get_field_from_name)(klass, cname.as_ptr());
            if !f.is_null() {
                return Some((self.field_get_offset)(f));
            }
            klass = (self.class_get_parent)(klass);
            depth += 1;
        }
        None
    }

    /// A static field of `klass`, with the class initialised so the value is final.
    pub unsafe fn find_static_field(&self, klass: *mut Il2CppClass, name: &str) -> Option<*mut Il2CppFieldInfo> {
        let cname = CString::new(name).ok()?;
        let field = (self.class_get_field_from_name)(klass, cname.as_ptr());
        if field.is_null() {
            return None;
        }
        (self.runtime_class_init)(klass);
        Some(field)
    }

    /// A function of the engine, such as `UnityEngine.AssetBundle::LoadFromFileAsync_Internal`. All callers in C# end there,
    /// also where the compiler has put the method in between into the caller.
    pub unsafe fn engine_function(&self, name: &str) -> Option<*mut c_void> {
        let name = CString::new(name).ok()?;
        Some(self.resolve_icall?(name.as_ptr())).filter(|f| !f.is_null())
    }

    /// Calls a method that returns an object. `None` if it is missing, throws or returns null.
    pub unsafe fn invoke(&self, object: *mut c_void, name: &str, args: &mut [*mut c_void]) -> Option<*mut c_void> {
        if object.is_null() {
            return None;
        }
        let (method, _) = self.find_method(*object.cast(), name, args.len() as i32)?;
        self.run(method, object, args)
    }

    /// Calls a method that returns nothing. False if it throws.
    pub unsafe fn call(&self, method: *const Il2CppMethodInfo, object: *mut c_void, args: &mut [*mut c_void]) -> bool {
        let mut exception: *mut c_void = null_mut();
        (self.runtime_invoke)(method, object, args.as_mut_ptr(), &mut exception);
        exception.is_null()
    }

    /// `object` is null for a method without one, and the value itself for a boxed value.
    pub unsafe fn run(
        &self,
        method: *const Il2CppMethodInfo,
        object: *mut c_void,
        args: &mut [*mut c_void],
    ) -> Option<*mut c_void> {
        let mut exception: *mut c_void = null_mut();
        let result = (self.runtime_invoke)(method, object, args.as_mut_ptr(), &mut exception);
        (exception.is_null() && !result.is_null()).then_some(result)
    }

    /// The name of the class that an object of the game has.
    pub unsafe fn class_name(&self, object: *mut c_void) -> Option<String> {
        if object.is_null() {
            return None;
        }
        Some(CStr::from_ptr((self.class_get_name)(*object.cast())).to_str().ok()?.to_owned())
    }

    /// A component on the same object of the game as `component`.
    pub unsafe fn sibling(&self, component: *mut c_void, class: *mut Il2CppClass) -> Option<*mut c_void> {
        let kind = (self.type_get_object)((self.class_get_type)(class));
        self.invoke(component, "GetComponent", &mut [kind])
    }

    /// A component on the same object of the game as `component` or on one that contains it, hidden or not.
    pub unsafe fn parent(&self, component: *mut c_void, class: *mut Il2CppClass) -> Option<*mut c_void> {
        let kind = (self.type_get_object)((self.class_get_type)(class));
        let mut hidden_too = true;
        self.invoke(component, "GetComponentInParent", &mut [kind, (&raw mut hidden_too).cast()])
    }

    /// A component on the same object of the game as `component` or on one inside of it, hidden or not.
    pub unsafe fn child(&self, component: *mut c_void, class: *mut Il2CppClass) -> Option<*mut c_void> {
        let kind = (self.type_get_object)((self.class_get_type)(class));
        let mut hidden_too = true;
        self.invoke(component, "GetComponentInChildren", &mut [kind, (&raw mut hidden_too).cast()])
    }

    /// Shows or hides the object that has this component.
    pub unsafe fn show(&self, component: *mut c_void, mut is_shown: bool) {
        if let Some(object) = self.invoke(component, "get_gameObject", &mut []) {
            self.invoke(object, "SetActive", &mut [(&raw mut is_shown).cast()]);
        }
    }

    pub unsafe fn read_string(s: *const Il2CppString, max_chars: usize) -> Option<String> {
        if s.is_null() {
            return None;
        }
        let len = *(s.cast::<u8>().add(0x10) as *const i32);
        if len <= 0 || (len as usize) > max_chars {
            return None;
        }
        let chars_ptr = s.cast::<u8>().add(0x14) as *const u16;
        let slice = std::slice::from_raw_parts(chars_ptr, len as usize);
        String::from_utf16(slice).ok()
    }

    pub unsafe fn new_string(&self, s: &str) -> *mut Il2CppString {
        let Ok(cs) = CString::new(s) else {
            return null_mut();
        };
        (self.string_new)(cs.as_ptr())
    }
}
