//! Build rkyv-serialized bonzo messages from CLI arguments.
//!
//! Uses the schema extracted from the ELF to determine the enum variant index
//! and field layout, then constructs the archived bytes directly.
//!
//! Rkyv enum layout (Archive derive):
//!   [variant_tag: u32 LE][fields...padded to largest variant size]
//!
//! For primitive fields (u32, i32, u64, etc.) the archived representation
//! is just the native little-endian bytes. Alignment is 4 bytes.
//!
//! For String fields, we use rkyv's serializer to produce correct relative
//! pointers and out-of-line data.

use crate::schema::SkillInfo;

/// Build a serialized message from a method name and string arguments.
///
/// Returns the rkyv-archived bytes for the message enum variant.
pub fn build_message(schema: &SkillInfo, method: &str, args: &[String]) -> Result<Vec<u8>, String> {
    let (variant_idx, msg) = schema
        .messages
        .iter()
        .enumerate()
        .find(|(_, m)| m.name == method)
        .ok_or_else(|| format!("unknown method '{method}'"))?;

    if args.len() != msg.params.len() {
        return Err(format!(
            "method '{}' expects {} args, got {}",
            method,
            msg.params.len(),
            args.len()
        ));
    }

    let has_complex = msg.params.iter().any(|p| is_complex_type(&p.ty));

    if has_complex {
        build_message_rkyv(schema, variant_idx, msg, args)
    } else {
        build_message_flat(schema, variant_idx, msg, args)
    }
}

/// Returns true for types that need rkyv serialization (relative pointers).
fn is_complex_type(ty: &str) -> bool {
    matches!(ty, "String" | "Vec" | "Option") || ty.starts_with("Vec<") || ty.starts_with("Option<")
}

/// Build message for variants with only primitive fields (manual layout).
fn build_message_flat(
    schema: &SkillInfo,
    variant_idx: usize,
    msg: &crate::schema::MessageInfo,
    args: &[String],
) -> Result<Vec<u8>, String> {
    let max_payload = schema
        .messages
        .iter()
        .map(|m| variant_payload_size(m))
        .max()
        .unwrap_or(0);

    let total = align4(4 + max_payload);
    let mut buf = vec![0u8; total];

    buf[0..4].copy_from_slice(&(variant_idx as u32).to_le_bytes());

    let mut offset = 4;
    for (param, arg) in msg.params.iter().zip(args.iter()) {
        let size = write_primitive(&mut buf, offset, &param.ty, arg)?;
        offset += align4(size);
    }

    Ok(buf)
}

/// Build message using rkyv serialization for complex types.
///
/// Strategy: serialize a wrapper struct that matches the rkyv layout of the
/// target enum variant. We use `rkyv::to_bytes` on a dynamically-constructed
/// value.
fn build_message_rkyv(
    _schema: &SkillInfo,
    variant_idx: usize,
    msg: &crate::schema::MessageInfo,
    args: &[String],
) -> Result<Vec<u8>, String> {
    // For single-String-param variants, serialize the String with rkyv and
    // prepend the enum variant tag.
    if msg.params.len() == 1 && msg.params[0].ty == "String" {
        let value = &args[0];
        let string_bytes =
            rkyv::to_bytes::<rkyv::rancor::Error>(value).map_err(|e| format!("rkyv: {e}"))?;

        // Enum layout: [tag: u32 LE][payload (= ArchivedString)]
        // rkyv places tag before the archived field data.
        let tag_bytes = (variant_idx as u32).to_le_bytes();
        let mut buf = Vec::with_capacity(4 + string_bytes.len());
        buf.extend_from_slice(&tag_bytes);
        buf.extend_from_slice(&string_bytes);
        return Ok(buf);
    }

    Err(format!(
        "complex message types not yet supported for method '{}'",
        msg.name
    ))
}

fn variant_payload_size(msg: &crate::schema::MessageInfo) -> usize {
    let mut size = 0;
    for p in &msg.params {
        size += align4(type_size(&p.ty));
    }
    size
}

fn type_size(ty: &str) -> usize {
    match ty {
        "u8" | "i8" | "bool" => 1,
        "u16" | "i16" => 2,
        "u32" | "i32" | "f32" => 4,
        "u64" | "i64" | "f64" => 8,
        _ => 0,
    }
}

fn write_primitive(buf: &mut [u8], offset: usize, ty: &str, value: &str) -> Result<usize, String> {
    match ty {
        "u32" => {
            let v: u32 = value.parse().map_err(|e| format!("invalid u32 '{value}': {e}"))?;
            buf[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
            Ok(4)
        }
        "i32" => {
            let v: i32 = value.parse().map_err(|e| format!("invalid i32 '{value}': {e}"))?;
            buf[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
            Ok(4)
        }
        "u64" => {
            let v: u64 = value.parse().map_err(|e| format!("invalid u64 '{value}': {e}"))?;
            buf[offset..offset + 8].copy_from_slice(&v.to_le_bytes());
            Ok(8)
        }
        "i64" => {
            let v: i64 = value.parse().map_err(|e| format!("invalid i64 '{value}': {e}"))?;
            buf[offset..offset + 8].copy_from_slice(&v.to_le_bytes());
            Ok(8)
        }
        "u8" => {
            let v: u8 = value.parse().map_err(|e| format!("invalid u8 '{value}': {e}"))?;
            buf[offset] = v;
            Ok(1)
        }
        "i8" => {
            let v: i8 = value.parse().map_err(|e| format!("invalid i8 '{value}': {e}"))?;
            buf[offset] = v as u8;
            Ok(1)
        }
        "u16" => {
            let v: u16 = value.parse().map_err(|e| format!("invalid u16 '{value}': {e}"))?;
            buf[offset..offset + 2].copy_from_slice(&v.to_le_bytes());
            Ok(2)
        }
        "i16" => {
            let v: i16 = value.parse().map_err(|e| format!("invalid i16 '{value}': {e}"))?;
            buf[offset..offset + 2].copy_from_slice(&v.to_le_bytes());
            Ok(2)
        }
        "bool" => {
            let v: bool = value.parse().map_err(|e| format!("invalid bool '{value}': {e}"))?;
            buf[offset] = v as u8;
            Ok(1)
        }
        "f32" => {
            let v: f32 = value.parse().map_err(|e| format!("invalid f32 '{value}': {e}"))?;
            buf[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
            Ok(4)
        }
        "f64" => {
            let v: f64 = value.parse().map_err(|e| format!("invalid f64 '{value}': {e}"))?;
            buf[offset..offset + 8].copy_from_slice(&v.to_le_bytes());
            Ok(8)
        }
        _ => Err(format!("unsupported primitive type '{ty}'")),
    }
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// Decode a rkyv-serialized reply buffer into a human-readable string.
///
/// The reply is an rkyv-archived reply enum. rkyv places the inline portion
/// (tag + payload) at the END of the buffer. Out-of-line data (strings, vecs)
/// precedes it.
///
/// For primitive replies: the value is right after the 4-byte tag, which is
/// at `buf.len() - (4 + payload_size)`.
///
/// For String replies: the ArchivedString is the last 8 bytes of the inline
/// portion, preceded by the 4-byte tag. We deserialize using rkyv.
pub fn decode_reply(buf: &[u8], return_type: Option<&str>) -> Option<String> {
    let ty = return_type?;

    match ty {
        "()" => return Some("()".into()),
        "String" => return decode_reply_string(buf),
        _ => {}
    }

    // For primitive types, the reply enum inline portion is at the end:
    // [tag: u32][payload (padded to largest variant)][possible padding]
    // The payload starts right after the tag.
    // Since we don't know the largest variant's payload size, we read
    // the value right after the tag. The tag is the first field in the
    // inline portion, but we need to find where the inline portion starts.
    //
    // For all-primitive enums (like CounterReply), there's no out-of-line
    // data, so the buffer IS the inline portion: tag at offset 0, payload at 4.
    if buf.len() < 8 {
        return None;
    }

    // Read value at offset 4 (right after tag).
    let offset = 4;
    match ty {
        "u32" => {
            let v = u32::from_le_bytes(buf[offset..offset + 4].try_into().ok()?);
            Some(v.to_string())
        }
        "i32" => {
            let v = i32::from_le_bytes(buf[offset..offset + 4].try_into().ok()?);
            Some(v.to_string())
        }
        "u64" => {
            let v = u64::from_le_bytes(buf[offset..offset + 8].try_into().ok()?);
            Some(v.to_string())
        }
        "i64" => {
            let v = i64::from_le_bytes(buf[offset..offset + 8].try_into().ok()?);
            Some(v.to_string())
        }
        "u8" => Some(buf[offset].to_string()),
        "i8" => Some((buf[offset] as i8).to_string()),
        "u16" => {
            let v = u16::from_le_bytes(buf[offset..offset + 2].try_into().ok()?);
            Some(v.to_string())
        }
        "i16" => {
            let v = i16::from_le_bytes(buf[offset..offset + 2].try_into().ok()?);
            Some(v.to_string())
        }
        "bool" => Some(if buf[offset] != 0 { "true" } else { "false" }.into()),
        "f32" => {
            let v = f32::from_le_bytes(buf[offset..offset + 4].try_into().ok()?);
            Some(v.to_string())
        }
        "f64" => {
            let v = f64::from_le_bytes(buf[offset..offset + 8].try_into().ok()?);
            Some(v.to_string())
        }
        _ => None,
    }
}

/// Decode a reply containing an ArchivedString.
///
/// The rkyv reply enum wraps the String in a variant. Rather than trying to
/// manually parse the complex rkyv enum layout, we look at the standalone
/// ArchivedString format:
///
/// Inline (<=8 chars): 8 bytes, string data left-aligned, padded with 0xff.
/// Out-of-line (>8 chars): [string data][padding][metadata: u32][rel_ptr: u32] (last 8 bytes).
///
/// For the reply enum, the tag (4 bytes) is inserted before the ArchivedString
/// in the inline portion. We remove it and fix up relative pointers.
fn decode_reply_string(buf: &[u8]) -> Option<String> {
    if buf.len() < 12 {
        return None;
    }

    // The enum inline portion is the last 12 bytes:
    //   [tag: u32][ArchivedString: 8 bytes]
    let inline_start = buf.len() - 12;
    let archived_str_bytes = &buf[inline_start + 4..]; // last 8 bytes

    // Check if inline (<=8 chars): rkyv uses the top 2 bits of byte[0].
    // Inline: (byte[0] & 0xC0) != 0x80
    // Out-of-line: (byte[0] & 0xC0) == 0x80 (the len_encoded has bit pattern 10xxxxxx)
    let is_inline = (archived_str_bytes[0] & 0xC0) != 0x80;

    if is_inline || inline_start == 0 {
        rkyv::from_bytes::<String, rkyv::rancor::Error>(archived_str_bytes).ok()
    } else {
        // For out-of-line strings, the data is at buf[0..inline_start].
        // We need to reconstruct a valid standalone archived String buffer:
        // [string data + padding][metadata: u32][rel_ptr: u32]
        // The relative pointer was computed relative to the position WITHIN the
        // reply buffer. We remove the tag (4 bytes), shifting the ArchivedString
        // 4 bytes earlier. Adjust the relative pointer by +4 to compensate.
        let mut reconstructed = Vec::with_capacity(buf.len() - 4);
        reconstructed.extend_from_slice(&buf[..inline_start]); // out-of-line data
        reconstructed.extend_from_slice(archived_str_bytes);    // ArchivedString

        // Adjust relative pointer (last 4 bytes).
        let ptr_offset = reconstructed.len() - 4;
        let old_ptr = i32::from_le_bytes(
            reconstructed[ptr_offset..ptr_offset + 4].try_into().ok()?,
        );
        let new_ptr = old_ptr + 4;
        reconstructed[ptr_offset..ptr_offset + 4].copy_from_slice(&new_ptr.to_le_bytes());

        rkyv::from_bytes::<String, rkyv::rancor::Error>(&reconstructed).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{MessageInfo, ParamInfo, SkillInfo};
    use rkyv::{Archive, Serialize, Deserialize, rancor};

    /// Mirror of the Counter skill's message enum for testing serialization.
    #[derive(Archive, Serialize, Deserialize)]
    enum CounterMsg {
        Increment { amount: u32 },
        GetCount,
        Reset,
    }

    fn counter_schema() -> SkillInfo {
        SkillInfo {
            name: "Counter".into(),
            version: "0.1.0".into(),
            messages: vec![
                MessageInfo {
                    name: "increment".into(),
                    params: vec![ParamInfo {
                        name: "amount".into(),
                        ty: "u32".into(),
                    }],
                    returns: "u32".into(),
                },
                MessageInfo {
                    name: "get_count".into(),
                    params: vec![],
                    returns: "u32".into(),
                },
                MessageInfo {
                    name: "reset".into(),
                    params: vec![],
                    returns: "u32".into(),
                },
            ],
        }
    }

    #[test]
    fn build_increment_message() {
        let schema = counter_schema();
        let bytes = build_message(&schema, "increment", &["1".into()]).unwrap();
        // variant 0, amount=1
        assert_eq!(bytes, vec![0, 0, 0, 0, 1, 0, 0, 0]);
    }

    #[test]
    fn build_get_count_message() {
        let schema = counter_schema();
        let bytes = build_message(&schema, "get_count", &[]).unwrap();
        // variant 1, no payload (padded to match largest variant)
        assert_eq!(bytes, vec![1, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn build_reset_message() {
        let schema = counter_schema();
        let bytes = build_message(&schema, "reset", &[]).unwrap();
        // variant 2, no payload
        assert_eq!(bytes, vec![2, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn wrong_arg_count() {
        let schema = counter_schema();
        let err = build_message(&schema, "increment", &[]).unwrap_err();
        assert!(err.contains("expects 1 args"));
    }

    #[test]
    fn compare_with_rkyv_increment() {
        let msg = CounterMsg::Increment { amount: 1 };
        let rkyv_bytes = rkyv::to_bytes::<rancor::Error>(&msg).unwrap();
        eprintln!("rkyv increment: {:?}", rkyv_bytes.as_slice());

        let schema = counter_schema();
        let manual_bytes = build_message(&schema, "increment", &["1".into()]).unwrap();
        eprintln!("manual increment: {:?}", manual_bytes);

        assert_eq!(rkyv_bytes.as_slice(), manual_bytes.as_slice(),
            "manual bytes must match rkyv serialization");
    }

    #[test]
    fn compare_with_rkyv_get_count() {
        let msg = CounterMsg::GetCount;
        let rkyv_bytes = rkyv::to_bytes::<rancor::Error>(&msg).unwrap();
        eprintln!("rkyv get_count: {:?}", rkyv_bytes.as_slice());

        let schema = counter_schema();
        let manual_bytes = build_message(&schema, "get_count", &[]).unwrap();
        eprintln!("manual get_count: {:?}", manual_bytes);

        assert_eq!(rkyv_bytes.as_slice(), manual_bytes.as_slice());
    }

    #[derive(Archive, Serialize, Deserialize)]
    enum EchoMsg {
        Echo { text: String },
        Greet { name: String },
        Stats,
    }

    fn echo_schema() -> SkillInfo {
        SkillInfo {
            name: "Echo".into(),
            version: "0.1.0".into(),
            messages: vec![
                MessageInfo {
                    name: "echo".into(),
                    params: vec![ParamInfo {
                        name: "text".into(),
                        ty: "String".into(),
                    }],
                    returns: "String".into(),
                },
                MessageInfo {
                    name: "greet".into(),
                    params: vec![ParamInfo {
                        name: "name".into(),
                        ty: "String".into(),
                    }],
                    returns: "String".into(),
                },
                MessageInfo {
                    name: "stats".into(),
                    params: vec![],
                    returns: "u32".into(),
                },
            ],
        }
    }

    #[test]
    fn compare_with_rkyv_echo() {
        let msg = EchoMsg::Echo {
            text: "hello".into(),
        };
        let rkyv_bytes = rkyv::to_bytes::<rancor::Error>(&msg).unwrap();
        eprintln!("rkyv echo: {:02x?}", rkyv_bytes.as_slice());

        let schema = echo_schema();
        let manual_bytes = build_message(&schema, "echo", &["hello".into()]).unwrap();
        eprintln!("manual echo: {:02x?}", manual_bytes);

        assert_eq!(
            rkyv_bytes.as_slice(),
            manual_bytes.as_slice(),
            "manual bytes must match rkyv serialization"
        );
    }

    #[test]
    fn compare_with_rkyv_greet() {
        let msg = EchoMsg::Greet {
            name: "world".into(),
        };
        let rkyv_bytes = rkyv::to_bytes::<rancor::Error>(&msg).unwrap();
        eprintln!("rkyv greet: {:02x?}", rkyv_bytes.as_slice());

        let schema = echo_schema();
        let manual_bytes = build_message(&schema, "greet", &["world".into()]).unwrap();
        eprintln!("manual greet: {:02x?}", manual_bytes);

        assert_eq!(
            rkyv_bytes.as_slice(),
            manual_bytes.as_slice(),
            "manual bytes must match rkyv serialization"
        );
    }

    #[derive(Archive, Serialize, Deserialize)]
    enum EchoReply {
        Echo(String),
        Greet(String),
        Stats(u32),
    }

    #[test]
    fn decode_string_reply() {
        let reply = EchoReply::Echo("hello world".into());
        let bytes = rkyv::to_bytes::<rancor::Error>(&reply).unwrap();
        eprintln!("rkyv echo reply: {:02x?}", bytes.as_slice());

        let decoded = decode_reply(&bytes, Some("String"));
        assert_eq!(decoded.as_deref(), Some("hello world"));
    }

    #[test]
    fn decode_u32_reply() {
        let reply = EchoReply::Stats(42);
        let bytes = rkyv::to_bytes::<rancor::Error>(&reply).unwrap();
        eprintln!("rkyv stats reply: {:02x?}", bytes.as_slice());

        let decoded = decode_reply(&bytes, Some("u32"));
        assert_eq!(decoded.as_deref(), Some("42"));
    }

    /// Simulate what run_dispatch produces for an Echo("hello") reply.
    #[test]
    fn simulate_run_dispatch_output() {
        #[derive(Archive, Serialize, Deserialize, Default)]
        struct Echo { call_count: u32 }

        let mut actor = Echo::default();
        actor.call_count = 1;

        let reply = EchoReply::Echo("hello".into());

        // Exactly what run_dispatch does:
        let state_out = rkyv::to_bytes::<rancor::Error>(&actor).unwrap();
        let reply_out = rkyv::to_bytes::<rancor::Error>(&reply).unwrap();

        eprintln!("state_out ({} bytes): {:02x?}", state_out.len(), state_out.as_slice());
        eprintln!("reply_out ({} bytes): {:02x?}", reply_out.len(), reply_out.as_slice());

        let total_len = 4 + state_out.len() + reply_out.len();
        let mut output = Vec::with_capacity(total_len);
        output.extend_from_slice(&(state_out.len() as u32).to_le_bytes());
        output.extend_from_slice(&state_out);
        output.extend_from_slice(&reply_out);

        eprintln!("full output ({} bytes): {:02x?}", output.len(), &output);

        // PVM produces: state_len=72, reply=84 bytes, total=160
        // Host should produce: state_len=4, reply=12, total=20
        assert_eq!(output.len(), 20);

        // Verify the reply is decodable
        let reply_bytes = &output[4 + state_out.len()..];
        let decoded = decode_reply(reply_bytes, Some("String"));
        assert_eq!(decoded.as_deref(), Some("hello"));
    }

    #[test]
    fn debug_echo_hello_sizes() {
        // Match the actual echo skill: Echo { call_count: u32 }
        #[derive(Archive, Serialize, Deserialize, Default)]
        struct Echo { call_count: u32 }

        let state = Echo { call_count: 1 };
        let state_bytes = rkyv::to_bytes::<rancor::Error>(&state).unwrap();
        eprintln!("state ({} bytes): {:02x?}", state_bytes.len(), state_bytes.as_slice());
        eprintln!("ArchivedEcho size: {}", core::mem::size_of::<ArchivedEcho>());

        let reply = EchoReply::Echo("hello".into());
        let reply_bytes = rkyv::to_bytes::<rancor::Error>(&reply).unwrap();
        eprintln!("echo(hello) reply ({} bytes): {:02x?}", reply_bytes.len(), reply_bytes.as_slice());
        eprintln!("ArchivedEchoReply size: {}", core::mem::size_of::<ArchivedEchoReply>());

        // Simulate full output
        let total = 4 + state_bytes.len() + reply_bytes.len();
        eprintln!("total output: {} bytes (state_len={})", total, state_bytes.len());
    }

    #[test]
    fn decode_actual_pvm_output() {
        // Actual raw output from PVM echo skill: `echo echo hello`
        let raw: Vec<u8> = vec![
            0x48, 0x00, 0x00, 0x00,
            // State (72 bytes)
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00,
            // Reply (84 bytes)
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x02, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00,
            0x16, 0x00, 0x00, 0x00,
        ];

        let (state, reply) = super::super::loader::split_output(&raw).unwrap();
        eprintln!("state ({} bytes): {:02x?}", state.len(), state);
        eprintln!("reply ({} bytes): {:02x?}", reply.len(), reply);

        // Try rkyv::from_bytes for the state as Echo { call_count: u32 }
        #[derive(Archive, Serialize, Deserialize, Default, Debug)]
        struct Echo { call_count: u32 }

        // rkyv root is at buf.len() - sizeof(ArchivedEcho)
        let root_pos = state.len() - core::mem::size_of::<ArchivedEcho>();
        eprintln!("state root_pos: {}, ArchivedEcho size: {}",
            root_pos, core::mem::size_of::<ArchivedEcho>());
        eprintln!("state root bytes: {:02x?}", &state[root_pos..]);

        // Try deserialization
        let result = rkyv::from_bytes::<Echo, rkyv::rancor::Error>(state);
        eprintln!("state deserialized: {:?}", result);

        // Reply analysis
        eprintln!("ArchivedEchoReply size: {}", core::mem::size_of::<ArchivedEchoReply>());
        let reply_root_pos = reply.len() - core::mem::size_of::<ArchivedEchoReply>();
        eprintln!("reply root_pos: {}, reply root bytes: {:02x?}",
            reply_root_pos, &reply[reply_root_pos..]);

        // Try decode_reply
        let decoded = decode_reply(reply, Some("String"));
        eprintln!("decoded reply: {:?}", decoded);
    }
}
