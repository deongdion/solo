//! Installing a device profile (PLAN.md F15): the guest reads its system properties through
//! `__system_property_get` — or the lower-level `__system_property_find`/`__system_property_read`,
//! which a library uses to sidestep a hook on the first — all intercepted to answer from the
//! profile, and `/proc/cpuinfo` from the same profile, so every source describes one coherent
//! device.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use backend::Arch;
use ::device::Profile;

use crate::hooks::{Flow, Hook};
use crate::{Emulator, Error};

/// The longest value `__system_property_get` may return (bionic's `PROP_VALUE_MAX`), minus the
/// terminator.
const PROP_VALUE_MAX: usize = 91;
/// The `value` array in bionic's `prop_info` (`PROP_VALUE_MAX` including the terminator): the
/// synthetic `prop_info` `__system_property_find` hands back uses the real layout
/// `{ u32 serial; char value[92]; char name[]; }`, so a caller that reads `pi->value` at offset 4
/// or the length from `serial >> 24` sees the same thing bionic would.
const PROP_INFO_VALUE: usize = 92;

impl Emulator {
    /// The architecture as the device profile names it.
    pub(crate) fn profile_arch(&self) -> ::device::profile::Arch {
        match self.arch() {
            Arch::Arm64 => ::device::profile::Arch::Arm64,
            Arch::Arm32 => ::device::profile::Arch::Arm32,
        }
    }

    /// Installs a device profile: writes `/proc/cpuinfo` for the profile and intercepts
    /// `__system_property_get` on `libc` so the guest's property reads answer from it. Call after
    /// loading libc and before the code that reads properties (init functions, `JNI_OnLoad`).
    /// The profile is carried by `fork` and `restore`.
    ///
    /// `profile.check(..)` reports contradictions; this does not reject a profile, so an
    /// intentionally odd one can be installed.
    pub fn install_device_profile(&mut self, libc: usize, profile: Profile) -> Result<(), Error> {
        let arch = self.profile_arch();
        self.kernel.vfs.add_file("/proc/cpuinfo", profile.cpuinfo(arch).into_bytes());
        self.kernel.vfs.add_file("/proc/stat", profile.stat().into_bytes());
        // Mirror the device properties into the VM so the Android framework models (Build,
        // Settings) answer from the same device the native code reads through libc.
        for (key, value) in profile.properties() {
            self.vm.device_properties.insert(key.clone(), value.clone());
        }
        let profile = Arc::new(profile);
        self.profile = Some(profile.clone());

        // int __system_property_get(const char* name, char* value): writes the value (NUL
        // terminated) into `value` and returns its length, or 0 when the property is unset.
        let hook = Hook::on_enter(move |emu, call| {
            let name = emu.cpu.memory().read_cstr(call.arg(emu, 0)?, 256)?;
            let name = String::from_utf8_lossy(&name).into_owned();
            let value = match profile.get(&name) {
                Some(value) => value,
                None => {
                    *emu.kernel.missing_properties.entry(name).or_insert(0) += 1;
                    ""
                }
            };
            let out = call.arg(emu, 1)?;
            let mut bytes = value.as_bytes();
            if bytes.len() > PROP_VALUE_MAX {
                bytes = &bytes[..PROP_VALUE_MAX];
            }
            let mut buf = bytes.to_vec();
            buf.push(0);
            emu.cpu.memory_mut().write(out, &buf)?;
            Ok(Flow::Return(bytes.len() as u64))
        });
        self.hook_symbol(libc, "__system_property_get", hook)?;

        // The lower-level public API a plugin uses to read a property without __system_property_get
        // (a common way to sidestep a hook on that one symbol): __system_property_find(name) returns
        // an opaque prop_info*, which __system_property_read(pi, name, value) then decodes. Answer
        // both from the same profile, so every path reports one coherent device. find hands back a
        // synthetic prop_info in host memory with bionic's real layout; read decodes that struct, so
        // the two stay consistent and a caller that reads the struct's fields directly still sees
        // the profile's value.
        let find_profile = self.profile.clone().unwrap();
        let cache: Arc<Mutex<HashMap<String, u64>>> = Arc::new(Mutex::new(HashMap::new()));
        // prop_info* __system_property_find(const char* name)
        let find = Hook::on_enter(move |emu, call| {
            let name = emu.cpu.memory().read_cstr(call.arg(emu, 0)?, 256)?;
            let name = String::from_utf8_lossy(&name).into_owned();
            if let Some(&at) = cache.lock().unwrap().get(&name) {
                return Ok(Flow::Return(at));
            }
            let value = match find_profile.get(&name) {
                Some(value) => value,
                None => {
                    *emu.kernel.missing_properties.entry(name).or_insert(0) += 1;
                    return Ok(Flow::Return(0));
                }
            };
            let mut bytes = value.as_bytes();
            if bytes.len() > PROP_VALUE_MAX {
                bytes = &bytes[..PROP_VALUE_MAX];
            }
            let mut buf = Vec::with_capacity(4 + PROP_INFO_VALUE + name.len() + 1);
            buf.extend_from_slice(&((bytes.len() as u32) << 24).to_le_bytes()); // serial: length in the high bits
            let mut value_field = vec![0u8; PROP_INFO_VALUE];
            value_field[..bytes.len()].copy_from_slice(bytes);
            buf.extend_from_slice(&value_field);
            buf.extend_from_slice(name.as_bytes());
            buf.push(0);
            let at = emu.host_alloc(&buf)?;
            cache.lock().unwrap().insert(name, at);
            Ok(Flow::Return(at))
        });
        self.hook_symbol(libc, "__system_property_find", find)?;

        // int __system_property_read(const prop_info* pi, char* name, char* value)
        let read = Hook::on_enter(move |emu, call| {
            let pi = call.arg(emu, 0)?;
            let name_out = call.arg(emu, 1)?;
            let value_out = call.arg(emu, 2)?;
            if pi == 0 {
                return Ok(Flow::Return(0));
            }
            let value = emu.cpu.memory().read_cstr(pi + 4, PROP_VALUE_MAX + 1)?;
            if name_out != 0 {
                let mut name = emu.cpu.memory().read_cstr(pi + 4 + PROP_INFO_VALUE as u64, 256)?;
                name.push(0);
                emu.cpu.memory_mut().write(name_out, &name)?;
            }
            if value_out != 0 {
                let mut buf = value.clone();
                buf.push(0);
                emu.cpu.memory_mut().write(value_out, &buf)?;
            }
            Ok(Flow::Return(value.len() as u64))
        });
        self.hook_symbol(libc, "__system_property_read", read)?;
        Ok(())
    }

    /// The installed profile, if any.
    pub fn device_profile(&self) -> Option<&Profile> {
        self.profile.as_deref()
    }
}
