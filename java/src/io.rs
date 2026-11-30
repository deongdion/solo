//! java.io / java.util.zip output streams: `ByteArrayOutputStream` and `GZIPOutputStream`, the pair
//! a device SDK uses to gzip a payload before encrypting it. The gzip stream buffers its writes and
//! compresses into the wrapped `ByteArrayOutputStream` on finish, so `toByteArray()` returns a
//! well-formed gzip member. Receivers are identified by their host data, not their class.

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use javavm::{Array, Call, CallKind, Data, JResult, ObjectId, Value, Vm};

/// A `ByteArrayOutputStream`'s accumulated bytes.
#[derive(Clone)]
struct Baos(Vec<u8>);

/// A `GZIPOutputStream`: the wrapped stream it compresses into, its pending input, and whether its
/// trailer has been written (`finish`/`close` are idempotent together, as in the JDK).
#[derive(Clone)]
struct Gzip {
    target: ObjectId,
    buf: Vec<u8>,
    finished: bool,
}

/// A `java.io.File`'s abstract pathname. The model answers the path, name and existence queries;
/// the directory it names is served by the VFS (the runtime maps the app data dir), so native code
/// that resolves a cache/files directory and then opens it sees one coherent device path.
#[derive(Clone)]
pub(crate) struct File(String);

/// A `File` for an absolute device path.
pub(crate) fn new_file(vm: &mut Vm, path: &str) -> ObjectId {
    vm.new_host_object("java/io/File", Box::new(File(path.to_string())))
}

/// `File(parent, child)` / `File(String)`: joins and normalizes like the JDK (single separators, no
/// trailing slash), enough for the paths native code builds under a directory it was handed.
fn join_path(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts.iter().filter(|p| !p.is_empty()) {
        if !out.is_empty() && !out.ends_with('/') {
            out.push('/');
        }
        out.push_str(part.trim_end_matches('/'));
    }
    out
}

/// The bytes of a `write` argument: `write([B)`, `write([BII)`, or `write(I)`.
fn written(vm: &Vm, call: &Call, key: &str) -> Option<Vec<u8>> {
    let a = call.args;
    match key {
        "write([B)V" => vm.bytes(a[0].object()?),
        "write([BII)V" => {
            let bytes = vm.bytes(a[0].object()?)?;
            let (off, len) = (a[1].as_i32().max(0) as usize, a[2].as_i32().max(0) as usize);
            bytes.get(off..off + len).map(<[u8]>::to_vec)
        }
        "write(I)V" => Some(vec![a[0].as_i32() as u8]),
        _ => None,
    }
}

pub(crate) fn instance(vm: &mut Vm, call: &Call, this: ObjectId, key: &str) -> JResult<Option<Value>> {
    let class = vm.object_class(this).map(|c| vm.class_name(c).to_string()).unwrap_or_default();
    if call.kind == CallKind::Constructor {
        let data = match (class.as_str(), key) {
            ("java/io/ByteArrayOutputStream", "<init>()V") | ("java/io/ByteArrayOutputStream", "<init>(I)V") => Data::Host(Box::new(Baos(Vec::new()))),
            ("java/util/zip/GZIPOutputStream", _) if key.starts_with("<init>(Ljava/io/OutputStream;") => {
                let Some(target) = call.args.first().and_then(|v| v.object()) else {
                    return Err(crate::throw(vm, "java/lang/NullPointerException", "out"));
                };
                Data::Host(Box::new(Gzip { target, buf: Vec::new(), finished: false }))
            }
            ("java/io/File", _) => {
                let str_arg = |i: usize| call.args.get(i).and_then(|v| v.object()).and_then(|o| vm.string(o));
                let file_arg = |i: usize| call.args.get(i).and_then(|v| v.object()).and_then(|o| vm.host_data::<File>(o)).map(|f| f.0.clone());
                let path = match key {
                    "<init>(Ljava/lang/String;)V" => str_arg(0).unwrap_or_default(),
                    "<init>(Ljava/lang/String;Ljava/lang/String;)V" => join_path(&[&str_arg(0).unwrap_or_default(), &str_arg(1).unwrap_or_default()]),
                    "<init>(Ljava/io/File;Ljava/lang/String;)V" => join_path(&[&file_arg(0).unwrap_or_default(), &str_arg(1).unwrap_or_default()]),
                    _ => return Ok(None),
                };
                Data::Host(Box::new(File(path)))
            }
            _ => return Ok(None),
        };
        vm.heap.get_mut(this).expect("live").data = data;
        return Ok(Some(Value::Void));
    }

    if vm.host_data::<Baos>(this).is_some() {
        return Ok(Some(match key {
            "write([B)V" | "write([BII)V" | "write(I)V" => {
                let bytes = written(vm, call, key).ok_or_else(|| crate::throw(vm, "java/lang/NullPointerException", "b"))?;
                vm.host_data_mut::<Baos>(this).expect("baos").0.extend(bytes);
                Value::Void
            }
            "toByteArray()[B" => {
                let bytes = vm.host_data::<Baos>(this).expect("baos").0.clone();
                Value::Object(vm.new_bytes(&bytes))
            }
            "size()I" => Value::Int(vm.host_data::<Baos>(this).expect("baos").0.len() as i32),
            "reset()V" => {
                vm.host_data_mut::<Baos>(this).expect("baos").0.clear();
                Value::Void
            }
            "toString()Ljava/lang/String;" => {
                let text = String::from_utf8_lossy(&vm.host_data::<Baos>(this).expect("baos").0).into_owned();
                Value::Object(vm.new_string(&text))
            }
            "flush()V" | "close()V" => Value::Void,
            _ => return Ok(None),
        }));
    }

    if let Some(file) = vm.host_data::<File>(this) {
        let path = file.0.clone();
        return Ok(Some(match key {
            "getPath()Ljava/lang/String;"
            | "getAbsolutePath()Ljava/lang/String;"
            | "getCanonicalPath()Ljava/lang/String;"
            | "toString()Ljava/lang/String;" => Value::Object(vm.new_string(&path)),
            "getName()Ljava/lang/String;" => Value::Object(vm.new_string(path.rsplit('/').next().unwrap_or(&path))),
            "getParent()Ljava/lang/String;" => match path.rsplit_once('/') {
                Some((parent, _)) if !parent.is_empty() => Value::Object(vm.new_string(parent)),
                Some(_) => Value::Object(vm.new_string("/")),
                None => Value::Null,
            },
            // The app's own directories exist and are writable on a device; the VFS serves them.
            "exists()Z" | "isDirectory()Z" | "canRead()Z" | "canWrite()Z" | "mkdirs()Z" | "mkdir()Z" => Value::Boolean(true),
            "isFile()Z" | "isAbsolute()Z" | "delete()Z" => Value::Boolean(key == "isAbsolute()Z" && path.starts_with('/')),
            "length()J" | "getFreeSpace()J" | "getUsableSpace()J" | "getTotalSpace()J" => Value::Long(0),
            _ => return Ok(None),
        }));
    }

    if vm.host_data::<Gzip>(this).is_some() {
        return Ok(Some(match key {
            "write([B)V" | "write([BII)V" | "write(I)V" => {
                let bytes = written(vm, call, key).ok_or_else(|| crate::throw(vm, "java/lang/NullPointerException", "b"))?;
                vm.host_data_mut::<Gzip>(this).expect("gzip").buf.extend(bytes);
                Value::Void
            }
            "finish()V" | "close()V" => {
                finish(vm, this)?;
                Value::Void
            }
            "flush()V" => Value::Void,
            _ => return Ok(None),
        }));
    }
    Ok(None)
}

/// Compresses the gzip stream's pending input into its wrapped `ByteArrayOutputStream`, once.
fn finish(vm: &mut Vm, this: ObjectId) -> JResult<()> {
    let gzip = vm.host_data::<Gzip>(this).expect("gzip");
    if gzip.finished {
        return Ok(());
    }
    let (target, buf) = (gzip.target, gzip.buf.clone());
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&buf).and_then(|()| encoder.finish()).map(|compressed| {
        if let Some(out) = vm.host_data_mut::<Baos>(target) {
            out.0.extend(compressed);
        } else if let Some(Data::Array(Array::Byte(a))) = vm.heap.get_mut(target).map(|o| &mut o.data) {
            a.extend(compressed.into_iter().map(|b| b as i8));
        }
    }).map_err(|e| crate::throw(vm, "java/io/IOException", &e.to_string()))?;
    vm.host_data_mut::<Gzip>(this).expect("gzip").finished = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_roundtrips_through_byte_array_stream() {
        use flate2::read::GzDecoder;
        use std::io::Read;

        let mut vm = Vm::new(0x1_0000_0000, 0x2_0000_0000);
        crate::install(&mut vm);
        let baos = vm.new_host_object("java/io/ByteArrayOutputStream", Box::new(Baos(Vec::new())));
        let payload = b"pinduoduo device fingerprint payload".repeat(4);
        let gz = vm.new_host_object("java/util/zip/GZIPOutputStream", Box::new(Gzip { target: baos, buf: payload.to_vec(), finished: false }));
        finish(&mut vm, gz).unwrap();
        let compressed = vm.host_data::<Baos>(baos).unwrap().0.clone();
        assert_eq!(&compressed[0..2], &[0x1f, 0x8b], "gzip magic");
        let mut decoded = Vec::new();
        GzDecoder::new(&compressed[..]).read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, payload, "gzip decompresses to the input");
    }
}
