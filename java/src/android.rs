//! Android framework models (android.*, plus java.util.UUID): the JNI callbacks a device-identity
//! SDK makes back into the platform — `Context.getSystemService`, `Settings.Secure.getString`, the
//! `Build` fields, permission checks, `Debug.isDebuggerConnected`. Values come from the installed
//! device profile (`vm.device_properties`) so the framework answers describe the same device the
//! native code reads through libc. Methods are matched by name and descriptor (each framework
//! method name is unique to its family), not by the receiver's concrete class.

use javavm::{Array, Call, FieldAccess, JResult, Value, Vm};

use crate::lang::new_string;

/// A java.util.UUID's 128 bits, as host data.
#[derive(Clone)]
struct Uuid(u128);

/// An `android.content.pm.Signature`'s raw certificate bytes, as host data. The emulator is not the
/// app's real signer, so the bytes are a stable synthetic placeholder: an app that hashes its own
/// signature to self-verify gets a consistent (but not its production) value, exactly as a
/// re-signed build would — which is the honest answer, not a forged match.
#[derive(Clone)]
struct Signature(Vec<u8>);

/// The synthetic signing certificate the `PackageManager` reports (a fixed, obviously-placeholder
/// DER-shaped blob; never a real certificate).
fn synthetic_signature() -> Vec<u8> {
    // A short, stable, clearly-fake byte string. Not a valid X.509 cert: code that merely reads the
    // bytes and hashes them works; code that parses the cert will see it is not genuine.
    b"solo-emulator-placeholder-signing-cert-v1".to_vec()
}

/// A device property, or a neutral default when no profile is installed.
fn prop<'a>(vm: &'a Vm, key: &str) -> Option<&'a str> {
    vm.device_properties.get(key).map(String::as_str)
}

/// `android.os.Build` / `Build.VERSION` static fields, mapped to the properties that back them.
fn build_field(class: &str, name: &str) -> Option<&'static str> {
    Some(match (class, name) {
        ("android/os/Build", "MODEL") => "ro.product.model",
        ("android/os/Build", "MANUFACTURER") => "ro.product.manufacturer",
        ("android/os/Build", "BRAND") => "ro.product.brand",
        ("android/os/Build", "PRODUCT") => "ro.product.name",
        ("android/os/Build", "DEVICE") => "ro.product.device",
        ("android/os/Build", "BOARD") => "ro.product.board",
        ("android/os/Build", "HARDWARE") => "ro.hardware",
        ("android/os/Build", "FINGERPRINT") => "ro.build.fingerprint",
        ("android/os/Build", "DISPLAY") => "ro.build.display.id",
        ("android/os/Build", "ID") => "ro.build.id",
        ("android/os/Build", "TAGS") => "ro.build.tags",
        ("android/os/Build", "TYPE") => "ro.build.type",
        ("android/os/Build", "BOOTLOADER") => "ro.bootloader",
        ("android/os/Build", "SERIAL") => "ro.serialno",
        ("android/os/Build", "HOST") => "ro.build.host",
        ("android/os/Build", "USER") => "ro.build.user",
        ("android/os/Build", "CPU_ABI") => "ro.product.cpu.abi",
        ("android/os/Build", "CPU_ABI2") => "ro.product.cpu.abi2",
        ("android/os/Build$VERSION", "RELEASE") => "ro.build.version.release",
        ("android/os/Build$VERSION", "INCREMENTAL") => "ro.build.version.incremental",
        ("android/os/Build$VERSION", "CODENAME") => "ro.build.version.codename",
        ("android/os/Build$VERSION", "SECURITY_PATCH") => "ro.build.version.security_patch",
        _ => return None,
    })
}

/// The string value of a `Context.*_SERVICE` constant (`Context.getSystemService` keys on it).
fn service_constant(name: &str) -> Option<&'static str> {
    Some(match name {
        "TELEPHONY_SERVICE" => "phone",
        "WIFI_SERVICE" => "wifi",
        "CONNECTIVITY_SERVICE" => "connectivity",
        "ACTIVITY_SERVICE" => "activity",
        "WINDOW_SERVICE" => "window",
        "SENSOR_SERVICE" => "sensor",
        "LOCATION_SERVICE" => "location",
        "ACCOUNT_SERVICE" => "account",
        "POWER_SERVICE" => "power",
        "AUDIO_SERVICE" => "audio",
        "KEYGUARD_SERVICE" => "keyguard",
        "CLIPBOARD_SERVICE" => "clipboard",
        "INPUT_METHOD_SERVICE" => "input_method",
        _ => return None,
    })
}

/// The manager class `getSystemService(name)` returns for a service name.
fn service_manager(name: &str) -> &'static str {
    match name {
        "phone" => "android/telephony/TelephonyManager",
        "wifi" => "android/net/wifi/WifiManager",
        "connectivity" => "android/net/ConnectivityManager",
        "activity" => "android/app/ActivityManager",
        "sensor" => "android/hardware/SensorManager",
        "location" => "android/location/LocationManager",
        "power" => "android/os/PowerManager",
        "audio" => "android/media/AudioManager",
        _ => "android/os/IInterface",
    }
}

pub(crate) fn static_field(vm: &mut Vm, field: &FieldAccess) -> Option<Value> {
    if field.this.is_some() {
        return None;
    }
    match (field.class, field.name) {
        ("android/content/Context", name) => service_constant(name).map(|s| new_string(vm, s)),
        // The constant's value is the key passed to Settings.Secure.getString.
        ("android/provider/Settings$Secure", "ANDROID_ID") => Some(new_string(vm, "android_id")),
        ("android/os/Build$VERSION", "SDK_INT") => {
            let sdk = prop(vm, "ro.build.version.sdk").and_then(|s| s.parse::<i32>().ok()).unwrap_or(23);
            Some(Value::Int(sdk))
        }
        ("android/os/Build$VERSION", "SDK") => {
            let sdk = prop(vm, "ro.build.version.sdk").unwrap_or("23").to_string();
            Some(new_string(vm, &sdk))
        }
        (class, name) => {
            let key = build_field(class, name)?;
            let value = prop(vm, key).unwrap_or("unknown").to_string();
            Some(new_string(vm, &value))
        }
    }
}

pub(crate) fn static_call(vm: &mut Vm, call: &Call, key: &str) -> JResult<Option<Value>> {
    let a = call.args;
    let text = |vm: &Vm, i: usize| a.get(i).and_then(|v| v.object()).and_then(|o| vm.string(o));
    Ok(match (call.class, key) {
        ("android/os/Debug", "isDebuggerConnected()Z") => Some(Value::Boolean(false)),
        ("java/util/UUID", "randomUUID()Ljava/util/UUID;") => Some(Value::Object(new_uuid(vm))),
        // The process-wide Application without a passed Context (what native code uses to reach the
        // framework when it holds no reference, e.g. SQLCipher's JNI_OnLoad). A plain Application is
        // a Context, so the getApplicationContext/getSystemService chain on it already works.
        ("android/app/ActivityThread", "currentApplication()Landroid/app/Application;") => {
            Some(plain(vm, "android/app/Application"))
        }
        // The ActivityThread singleton, carrying the system Context in the private fields native
        // framework code reaches by reflection to obtain a Context without an Activity
        // (`mSystemContext` / `mInitialApplication`; STEALIEN AppSuit reads the former). A plain
        // Application is a Context, so the field read's fallback and method dispatch on it work like
        // currentApplication's. unidbg models the same accessor set.
        ("android/app/ActivityThread", "currentActivityThread()Landroid/app/ActivityThread;") => {
            Some(current_activity_thread(vm))
        }
        ("android/provider/Settings$Secure", "getString(Landroid/content/ContentResolver;Ljava/lang/String;)Ljava/lang/String;")
        | ("android/provider/Settings$System", "getString(Landroid/content/ContentResolver;Ljava/lang/String;)Ljava/lang/String;") => {
            let name = text(vm, 1).unwrap_or_default();
            Some(secure_setting(vm, &name))
        }
        _ => None,
    })
}

pub(crate) fn instance(vm: &mut Vm, call: &Call, this: javavm::ObjectId, key: &str) -> JResult<Option<Value>> {
    // UUID is the one android-model receiver identified by its data rather than its method name.
    if let Some(&Uuid(bits)) = vm.host_data::<Uuid>(this) {
        return Ok(match key {
            "toString()Ljava/lang/String;" => Some(new_string(vm, &format_uuid(bits))),
            "getMostSignificantBits()J" => Some(Value::Long((bits >> 64) as i64)),
            "getLeastSignificantBits()J" => Some(Value::Long(bits as i64)),
            "hashCode()I" => Some(Value::Int((bits ^ (bits >> 64)) as i32)),
            _ => None,
        });
    }
    // Signature is likewise identified by its bytes: an app reads them to self-verify its signer.
    if let Some(bytes) = vm.host_data::<Signature>(this).map(|s| s.0.clone()) {
        return Ok(match key {
            "toByteArray()[B" => Some(Value::Object(vm.new_bytes(&bytes))),
            "toString()Ljava/lang/String;" | "toCharsString()Ljava/lang/String;" => {
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                Some(new_string(vm, &hex))
            }
            // Arrays.hashCode(byte[]): 31*h + element, element the signed byte widened to int.
            "hashCode()I" => Some(Value::Int(bytes.iter().fold(1i32, |h, &b| h.wrapping_mul(31).wrapping_add(b as i8 as i32)))),
            _ => None,
        });
    }
    let text = |vm: &Vm, i: usize| call.args.get(i).and_then(|v| v.object()).and_then(|o| vm.string(o));
    Ok(match key {
        // Context: hand back live manager/resolver objects and deny runtime permissions (a real
        // process without the permission granted), so phone-state-gated paths take their fallback.
        "getSystemService(Ljava/lang/String;)Ljava/lang/Object;" => {
            let name = text(vm, 0).unwrap_or_default();
            let class = service_manager(&name);
            let id = vm.class(class);
            Some(Value::Object(vm.new_object(id)))
        }
        "getContentResolver()Landroid/content/ContentResolver;" => Some(plain(vm, "android/content/ContentResolver")),
        "getPackageManager()Landroid/content/pm/PackageManager;" => Some(plain(vm, "android/content/pm/PackageManager")),
        "getApplicationContext()Landroid/content/Context;" | "getBaseContext()Landroid/content/Context;" => Some(Value::Object(this)),
        // ActivityThread's public context accessors, returning the Context it carries (set up by
        // currentActivityThread); the same family as the mSystemContext field read.
        "getSystemContext()Landroid/app/ContextImpl;" | "getApplication()Landroid/app/Application;" => {
            Some(vm.heap.get(this).and_then(|o| o.fields.get("mSystemContext").copied()).unwrap_or_else(|| plain(vm, "android/app/Application")))
        }
        "getContentResolver()Ljava/lang/Object;" => Some(plain(vm, "android/content/ContentResolver")),
        // Context's private-storage directories, built on the app data dir (`vm.app_data_dir`, the
        // same package `/proc/self/maps` names), so the path a library resolves here and then opens
        // is the one the VFS serves. All return a `java.io.File`.
        "getDataDir()Ljava/io/File;" => Some(Value::Object(crate::io::new_file(vm, &vm.app_data_dir.clone()))),
        "getCacheDir()Ljava/io/File;" => Some(context_dir(vm, "cache")),
        "getCodeCacheDir()Ljava/io/File;" => Some(context_dir(vm, "code_cache")),
        "getFilesDir()Ljava/io/File;" => Some(context_dir(vm, "files")),
        "getNoBackupFilesDir()Ljava/io/File;" => Some(context_dir(vm, "no_backup")),
        "getExternalCacheDir()Ljava/io/File;" => Some(external_dir(vm, "cache")),
        "getExternalFilesDir(Ljava/lang/String;)Ljava/io/File;" => {
            let sub = text(vm, 0);
            Some(external_dir(vm, &sub.map_or_else(|| "files".to_string(), |t| if t.is_empty() { "files".to_string() } else { format!("files/{t}") })))
        }
        "getDir(Ljava/lang/String;I)Ljava/io/File;" => {
            let name = text(vm, 0).unwrap_or_default();
            Some(context_dir(vm, &format!("app_{name}")))
        }
        "getDatabasePath(Ljava/lang/String;)Ljava/io/File;" => {
            let name = text(vm, 0).unwrap_or_default();
            Some(context_dir(vm, &format!("databases/{name}")))
        }
        "getPackageName()Ljava/lang/String;" => {
            let pkg = vm.app_data_dir.rsplit('/').next().unwrap_or("com.example.app").to_string();
            Some(new_string(vm, &pkg))
        }
        "getPackageCodePath()Ljava/lang/String;" | "getPackageResourcePath()Ljava/lang/String;" => {
            let pkg = vm.app_data_dir.rsplit('/').next().unwrap_or("com.example.app").to_string();
            Some(new_string(vm, &format!("/data/app/{pkg}-1/base.apk")))
        }
        // PackageManager.getPackageInfo(name, flags): a self-integrity check reads the returned
        // PackageInfo for its version and, under GET_SIGNATURES, its signing certificate. Answer with
        // the queried package (the app's own when it asks for itself) and a synthetic signature; the
        // field reads resolve through the object's stored fields, so no field handler is needed.
        "getPackageInfo(Ljava/lang/String;I)Landroid/content/pm/PackageInfo;" => {
            let pkg = text(vm, 0).filter(|s| !s.is_empty()).unwrap_or_else(|| vm.app_data_dir.rsplit('/').next().unwrap_or("com.example.app").to_string());
            Some(package_info(vm, &pkg))
        }
        "checkSelfPermission(Ljava/lang/String;)I"
        | "checkCallingOrSelfPermission(Ljava/lang/String;)I"
        | "checkPermission(Ljava/lang/String;II)I" => Some(Value::Int(-1)), // PackageManager.PERMISSION_DENIED
        // TelephonyManager / WifiManager identity getters: empty when ungranted, as on a real
        // device without READ_PHONE_STATE. Return the shapes a caller expects.
        "getDeviceId()Ljava/lang/String;"
        | "getImei()Ljava/lang/String;"
        | "getSubscriberId()Ljava/lang/String;"
        | "getSimSerialNumber()Ljava/lang/String;"
        | "getLine1Number()Ljava/lang/String;" => Some(new_string(vm, "")),
        "getSimOperator()Ljava/lang/String;"
        | "getSimOperatorName()Ljava/lang/String;"
        | "getNetworkOperator()Ljava/lang/String;"
        | "getNetworkOperatorName()Ljava/lang/String;"
        | "getNetworkCountryIso()Ljava/lang/String;"
        | "getSimCountryIso()Ljava/lang/String;" => Some(new_string(vm, "")),
        "getPhoneType()I" | "getSimState()I" | "getNetworkType()I" | "getDataActivity()I" | "getDataState()I" => Some(Value::Int(0)),
        // Throwable.getStackTrace: an empty frame array (nothing to hide), which an anti-hook check
        // reads as "not instrumented".
        "getStackTrace()[Ljava/lang/StackTraceElement;" => {
            Some(Value::Object(vm.new_array(Array::Object(vec![]), Some("java/lang/StackTraceElement"))))
        }
        _ => None,
    })
}

/// A `File` for an app private-storage subdirectory under `vm.app_data_dir`.
fn context_dir(vm: &mut Vm, sub: &str) -> Value {
    let path = format!("{}/{sub}", vm.app_data_dir);
    Value::Object(crate::io::new_file(vm, &path))
}

/// A `File` for an app directory on external storage.
fn external_dir(vm: &mut Vm, sub: &str) -> Value {
    let pkg = vm.app_data_dir.rsplit('/').next().unwrap_or("com.example.app").to_string();
    let path = format!("/storage/emulated/0/Android/data/{pkg}/{sub}");
    Value::Object(crate::io::new_file(vm, &path))
}

/// A plain object of a named class.
fn plain(vm: &mut Vm, class: &str) -> Value {
    let id = vm.class(class);
    Value::Object(vm.new_object(id))
}

/// The ActivityThread singleton with the system Context stored in the private fields framework code
/// reads by reflection. The field read falls back to an object's stored fields, so no field handler
/// is needed.
/// A `PackageInfo` for `pkg`, with the fields a self-integrity check reads: packageName,
/// versionName/versionCode, a one-element `Signature[]` carrying the synthetic certificate, and an
/// `ApplicationInfo`. Values live in the object's field map, where the generic field-read path finds
/// them. The version is a neutral default (we do not parse the app's real manifest).
fn package_info(vm: &mut Vm, pkg: &str) -> Value {
    let info_class = vm.class("android/content/pm/PackageInfo");
    let info = vm.new_object(info_class);
    let name = new_string(vm, pkg);
    let version_name = new_string(vm, "1.0");
    let sig = vm.new_host_object("android/content/pm/Signature", Box::new(Signature(synthetic_signature())));
    let signatures = vm.new_array(Array::Object(vec![Some(sig)]), Some("android/content/pm/Signature"));
    let app_info_class = vm.class("android/content/pm/ApplicationInfo");
    let app_info = vm.new_object(app_info_class);
    if let Some(o) = vm.heap.get_mut(app_info) {
        o.fields.insert("packageName".into(), name);
        o.fields.insert("uid".into(), Value::Int(10000));
    }
    if let Some(o) = vm.heap.get_mut(info) {
        o.fields.insert("packageName".into(), name);
        o.fields.insert("versionName".into(), version_name);
        o.fields.insert("versionCode".into(), Value::Int(1));
        o.fields.insert("signatures".into(), Value::Object(signatures));
        o.fields.insert("applicationInfo".into(), Value::Object(app_info));
        o.fields.insert("firstInstallTime".into(), Value::Long(1_420_070_400_000));
        o.fields.insert("lastUpdateTime".into(), Value::Long(1_420_070_400_000));
    }
    Value::Object(info)
}

fn current_activity_thread(vm: &mut Vm) -> Value {
    let thread_class = vm.class("android/app/ActivityThread");
    let thread = vm.new_object(thread_class);
    let context_class = vm.class("android/app/Application");
    let context = vm.new_object(context_class);
    if let Some(o) = vm.heap.get_mut(thread) {
        o.fields.insert("mSystemContext".into(), Value::Object(context));
        o.fields.insert("mInitialApplication".into(), Value::Object(context));
    }
    Value::Object(thread)
}

/// Settings.Secure value for a key: a stable per-run ANDROID_ID, empty otherwise.
fn secure_setting(vm: &mut Vm, name: &str) -> Value {
    if name == "android_id" {
        // 64 bits as 16 lowercase hex digits, as Settings.Secure returns it.
        let id = prop(vm, "ro.serialno").map_or(0x9774d56d682e549c_u64, hash64);
        return new_string(vm, &format!("{id:016x}"));
    }
    Value::Null
}

/// A fresh random-looking (version-4) UUID object. Not a CSPRNG: identity SDKs only need a
/// well-formed, distinct value per call. The counter is per-Vm (`Vm::next_uuid_tick`), so a given
/// device reproduces the same sequence regardless of other emulators or test ordering.
fn new_uuid(vm: &mut Vm) -> javavm::ObjectId {
    let n = vm.next_uuid_tick();
    let hi = u128::from(splitmix(n)) << 64;
    let lo = u128::from(splitmix(n.wrapping_mul(0x9e3779b97f4a7c15)));
    let mut bits = hi | lo;
    bits &= !(0xf_u128 << 76); // clear version nibble (high nibble of byte 6)
    bits |= 0x4_u128 << 76; // version 4
    bits &= !(0x3_u128 << 62); // clear variant bits (top 2 of byte 8)
    bits |= 0x2_u128 << 62; // RFC 4122 variant (10xx)
    vm.new_host_object("java/util/UUID", Box::new(Uuid(bits)))
}

fn format_uuid(bits: u128) -> String {
    let b = bits.to_be_bytes();
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

fn hash64(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325_u64;
    for byte in s.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_is_well_formed_version_4() {
        let mut vm = Vm::new(0x1_0000_0000, 0x2_0000_0000);
        crate::install(&mut vm);
        let id = new_uuid(&mut vm);
        let Some(&Uuid(bits)) = vm.host_data::<Uuid>(id) else { panic!("uuid data") };
        let s = format_uuid(bits);
        assert_eq!(s.len(), 36);
        assert_eq!(&s[14..15], "4", "version nibble: {s}");
        assert!(matches!(&s[19..20], "8" | "9" | "a" | "b"), "variant nibble: {s}");
        // Distinct per call.
        let other = new_uuid(&mut vm);
        let Some(&Uuid(b2)) = vm.host_data::<Uuid>(other) else { panic!() };
        assert_ne!(bits, b2);
    }

    #[test]
    fn uuid_sequence_is_per_vm_not_a_process_global() {
        // Two freshly created devices reproduce the same sequence: the counter lives on the Vm, so
        // one emulator (or a parallel test) never shifts another's values. A process-global counter
        // would make the second Vm's first UUID differ from the first Vm's.
        let first_uuid = || {
            let mut vm = Vm::new(0x1_0000_0000, 0x2_0000_0000);
            crate::install(&mut vm);
            let id = new_uuid(&mut vm);
            let Some(&Uuid(bits)) = vm.host_data::<Uuid>(id) else { panic!() };
            bits
        };
        assert_eq!(first_uuid(), first_uuid());
    }

    #[test]
    fn build_fields_map_to_properties() {
        assert_eq!(build_field("android/os/Build", "MODEL"), Some("ro.product.model"));
        assert_eq!(build_field("android/os/Build", "FINGERPRINT"), Some("ro.build.fingerprint"));
        assert_eq!(build_field("android/os/Build", "NOT_A_FIELD"), None);
        assert_eq!(service_constant("TELEPHONY_SERVICE"), Some("phone"));
    }
}
