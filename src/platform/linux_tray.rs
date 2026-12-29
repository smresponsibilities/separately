use crate::badge::badge_rgba;
#[cfg(test)]
use crate::tray::execute_tray_action;
use crate::tray::{TrayAction, TrayFeedback, TrayMenu, TrayMenuItem};
use crate::{Failure, DEFAULT_BADGE};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const SNI_IFACE: &str = "org.kde.StatusNotifierItem";
const MENU_IFACE: &str = "com.canonical.dbusmenu";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";
const DBUS_IFACE: &str = "org.freedesktop.DBus";
const PEER_IFACE: &str = "org.freedesktop.DBus.Peer";
const INTROSPECT_IFACE: &str = "org.freedesktop.DBus.Introspectable";
const WATCHER_DEST: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

const ITEM_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.kde.StatusNotifierItem">
    <method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
  </interface>
  <interface name="org.freedesktop.DBus.Properties"/>
  <interface name="org.freedesktop.DBus.Introspectable"/>
</node>
"#;

const MENU_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="com.canonical.dbusmenu">
    <method name="GetLayout">
      <arg name="parentId" type="i" direction="in"/>
      <arg name="recursionDepth" type="i" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="revision" type="u" direction="out"/>
      <arg name="layout" type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="properties" type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg name="id" type="i" direction="in"/>
      <arg name="name" type="s" direction="in"/>
      <arg name="value" type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg name="id" type="i" direction="in"/>
      <arg name="eventId" type="s" direction="in"/>
      <arg name="data" type="v" direction="in"/>
      <arg name="timestamp" type="u" direction="in"/>
    </method>
    <method name="AboutToShow">
      <arg name="id" type="i" direction="in"/>
      <arg name="needUpdate" type="b" direction="out"/>
    </method>
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <signal name="LayoutUpdated">
      <arg name="revision" type="u"/>
      <arg name="parent" type="i"/>
    </signal>
  </interface>
  <interface name="org.freedesktop.DBus.Properties"/>
  <interface name="org.freedesktop.DBus.Introspectable"/>
</node>
"#;

const ROOT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <node name="StatusNotifierItem"/>
  <node name="MenuBar"/>
</node>
"#;

fn env_fail(missing: impl Into<String>, fix: impl Into<String>) -> Failure {
    Failure::EnvUnsupported {
        missing: missing.into(),
        fix: fix.into(),
    }
}

#[derive(Default)]
struct Encoder {
    buf: Vec<u8>,
}

impl Encoder {
    fn new() -> Self {
        Self::default()
    }

    fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    fn align(&mut self, align: usize) {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
    }

    fn byte(&mut self, value: u8) {
        self.buf.push(value);
    }

    fn boolean(&mut self, value: bool) {
        self.u32(if value { 1 } else { 0 });
    }

    fn i32(&mut self, value: i32) {
        self.align(4);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.align(4);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn string(&mut self, value: &str) {
        self.align(4);
        self.buf
            .extend_from_slice(&(value.len() as u32).to_le_bytes());
        self.buf.extend_from_slice(value.as_bytes());
        self.buf.push(0);
    }

    fn object_path(&mut self, value: &str) {
        self.string(value);
    }

    fn signature(&mut self, value: &str) {
        self.buf.push(value.len() as u8);
        self.buf.extend_from_slice(value.as_bytes());
        self.buf.push(0);
    }

    fn array<F: FnOnce(&mut Encoder)>(&mut self, element_align: usize, write: F) {
        self.align(4);
        let length_at = self.buf.len();
        self.buf.extend_from_slice(&[0u8; 4]);
        self.align(element_align);
        let start = self.buf.len();
        write(self);
        let length = (self.buf.len() - start) as u32;
        self.buf[length_at..length_at + 4].copy_from_slice(&length.to_le_bytes());
    }

    fn variant<F: FnOnce(&mut Encoder)>(&mut self, signature: &str, value_align: usize, write: F) {
        self.signature(signature);
        self.align(value_align);
        write(self);
    }
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
    big: bool,
}

impl<'a> Decoder<'a> {
    fn new(buf: &'a [u8], big: bool) -> Self {
        Self { buf, pos: 0, big }
    }

    fn align(&mut self, align: usize) -> Result<(), String> {
        let remainder = self.pos % align;
        if remainder != 0 {
            self.pos += align - remainder;
        }
        if self.pos > self.buf.len() {
            return Err("truncated D-Bus value".into());
        }
        Ok(())
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(count)
            .ok_or_else(|| "D-Bus value length overflow".to_string())?;
        if end > self.buf.len() {
            return Err("truncated D-Bus value".into());
        }
        let out = &self.buf[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.align(4)?;
        let bytes = self.take(4)?;
        let arr = [bytes[0], bytes[1], bytes[2], bytes[3]];
        Ok(if self.big {
            u32::from_be_bytes(arr)
        } else {
            u32::from_le_bytes(arr)
        })
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }

    fn string(&mut self) -> Result<String, String> {
        self.align(4)?;
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        let nul = self.take(1)?;
        if nul[0] != 0 {
            return Err("D-Bus string is missing its terminator".into());
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| "D-Bus string is not UTF-8".into())
    }

    fn object_path(&mut self) -> Result<String, String> {
        self.string()
    }

    fn signature(&mut self) -> Result<String, String> {
        let length = self.byte()? as usize;
        let bytes = self.take(length)?;
        let nul = self.take(1)?;
        if nul[0] != 0 {
            return Err("D-Bus signature is missing its terminator".into());
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| "D-Bus signature is not UTF-8".into())
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Message {
    kind: u8,
    serial: u32,
    path: Option<String>,
    interface: Option<String>,
    member: Option<String>,
    error_name: Option<String>,
    reply_serial: Option<u32>,
    destination: Option<String>,
    sender: Option<String>,
    signature: String,
    body: Vec<u8>,
    big: bool,
}

impl Message {
    fn call(
        serial: u32,
        path: &str,
        interface: &str,
        member: &str,
        destination: Option<&str>,
        signature: &str,
        body: Vec<u8>,
    ) -> Self {
        Self {
            kind: 1,
            serial,
            path: Some(path.into()),
            interface: Some(interface.into()),
            member: Some(member.into()),
            error_name: None,
            reply_serial: None,
            destination: destination.map(str::to_string),
            sender: None,
            signature: signature.into(),
            body,
            big: false,
        }
    }

    fn method_return(call: &Message, serial: u32, signature: &str, body: Vec<u8>) -> Self {
        Self {
            kind: 2,
            serial,
            path: None,
            interface: None,
            member: None,
            error_name: None,
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            sender: None,
            signature: signature.into(),
            body,
            big: false,
        }
    }

    fn error(call: &Message, serial: u32, name: &str, detail: &str) -> Self {
        let mut enc = Encoder::new();
        enc.string(detail);
        Self {
            kind: 3,
            serial,
            path: None,
            interface: None,
            member: None,
            error_name: Some(name.into()),
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            sender: None,
            signature: "s".into(),
            body: enc.into_vec(),
            big: false,
        }
    }

    fn signal(
        serial: u32,
        path: &str,
        interface: &str,
        member: &str,
        signature: &str,
        body: Vec<u8>,
    ) -> Self {
        Self {
            kind: 4,
            serial,
            path: Some(path.into()),
            interface: Some(interface.into()),
            member: Some(member.into()),
            error_name: None,
            reply_serial: None,
            destination: None,
            sender: None,
            signature: signature.into(),
            body,
            big: false,
        }
    }

    fn decoder(&self) -> Decoder<'_> {
        Decoder::new(&self.body, self.big)
    }
}

fn encode_message(message: &Message) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.byte(b'l');
    enc.byte(message.kind);
    enc.byte(0);
    enc.byte(1);
    enc.u32(message.body.len() as u32);
    enc.u32(message.serial);
    enc.array(8, |e| {
        if let Some(path) = &message.path {
            e.align(8);
            e.byte(1);
            e.variant("o", 4, |x| x.object_path(path));
        }
        if let Some(interface) = &message.interface {
            e.align(8);
            e.byte(2);
            e.variant("s", 4, |x| x.string(interface));
        }
        if let Some(member) = &message.member {
            e.align(8);
            e.byte(3);
            e.variant("s", 4, |x| x.string(member));
        }
        if let Some(error_name) = &message.error_name {
            e.align(8);
            e.byte(4);
            e.variant("s", 4, |x| x.string(error_name));
        }
        if let Some(reply_serial) = message.reply_serial {
            e.align(8);
            e.byte(5);
            e.variant("u", 4, |x| x.u32(reply_serial));
        }
        if let Some(destination) = &message.destination {
            e.align(8);
            e.byte(6);
            e.variant("s", 4, |x| x.string(destination));
        }
        if let Some(sender) = &message.sender {
            e.align(8);
            e.byte(7);
            e.variant("s", 4, |x| x.string(sender));
        }
        if !message.signature.is_empty() {
            e.align(8);
            e.byte(8);
            e.variant("g", 1, |x| x.signature(&message.signature));
        }
    });
    enc.align(8);
    enc.buf.extend_from_slice(&message.body);
    enc.into_vec()
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn read_u32_bytes(bytes: &[u8], big: bool) -> u32 {
    let arr = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if big {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    }
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut first = [0u8; 1];
    loop {
        match reader.read(&mut first) {
            Ok(0) => return Ok(false),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    buf[0] = first[0];
    if buf.len() > 1 {
        reader.read_exact(&mut buf[1..])?;
    }
    Ok(true)
}

fn read_message<R: Read>(reader: &mut R) -> io::Result<Option<Message>> {
    let mut fixed = [0u8; 12];
    if !read_exact_or_eof(reader, &mut fixed)? {
        return Ok(None);
    }
    if fixed[0] != b'l' && fixed[0] != b'B' {
        return Err(invalid_data("not a D-Bus message"));
    }
    let big = fixed[0] == b'B';
    if fixed[3] != 1 {
        return Err(invalid_data("unsupported D-Bus protocol version"));
    }
    let kind = fixed[1];
    let body_len = read_u32_bytes(&fixed[4..8], big) as usize;
    let serial = read_u32_bytes(&fixed[8..12], big);
    if body_len > 64 * 1024 * 1024 {
        return Err(invalid_data("D-Bus body is too large"));
    }
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes)?;
    let fields_len = read_u32_bytes(&len_bytes, big) as usize;
    if fields_len > 16 * 1024 * 1024 {
        return Err(invalid_data("D-Bus header fields are too large"));
    }
    let mut fields_buf = vec![0u8; fields_len];
    reader.read_exact(&mut fields_buf)?;
    let consumed = 16 + fields_len;
    let padding = (8 - (consumed % 8)) % 8;
    if padding > 0 {
        let mut pad = [0u8; 8];
        reader.read_exact(&mut pad[..padding])?;
    }
    let mut body = vec![0u8; body_len];
    reader.read_exact(&mut body)?;

    let mut message = Message {
        kind,
        serial,
        path: None,
        interface: None,
        member: None,
        error_name: None,
        reply_serial: None,
        destination: None,
        sender: None,
        signature: String::new(),
        body,
        big,
    };
    let mut dec = Decoder::new(&fields_buf, big);
    while dec.remaining() > 0 {
        dec.align(8).map_err(invalid_data)?;
        if dec.remaining() == 0 {
            break;
        }
        let code = dec.byte().map_err(invalid_data)?;
        let sig = dec.signature().map_err(invalid_data)?;
        match code {
            1 => message.path = Some(dec.object_path().map_err(invalid_data)?),
            2 => message.interface = Some(dec.string().map_err(invalid_data)?),
            3 => message.member = Some(dec.string().map_err(invalid_data)?),
            4 => message.error_name = Some(dec.string().map_err(invalid_data)?),
            5 => message.reply_serial = Some(dec.u32().map_err(invalid_data)?),
            6 => message.destination = Some(dec.string().map_err(invalid_data)?),
            7 => message.sender = Some(dec.string().map_err(invalid_data)?),
            8 => {
                if sig == "g" {
                    message.signature = dec.signature().map_err(invalid_data)?;
                } else {
                    return Err(invalid_data("unexpected signature header field"));
                }
            }
            9 => {
                if sig == "u" {
                    let _ = dec.u32().map_err(invalid_data)?;
                } else {
                    return Err(invalid_data("unexpected unix-fds header field"));
                }
            }
            0 => {}
            _ => return Err(invalid_data("unknown D-Bus header field")),
        }
    }
    Ok(Some(message))
}

extern "C" {
    fn getuid() -> u32;
}

fn read_line(stream: &mut UnixStream) -> io::Result<String> {
    let mut out = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        if byte[0] != b'\r' {
            out.push(byte[0]);
        }
        if out.len() > 4096 {
            return Err(invalid_data("D-Bus auth line is too long"));
        }
    }
    String::from_utf8(out).map_err(|_| invalid_data("D-Bus auth line is not UTF-8"))
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&value[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn session_bus_path() -> Result<PathBuf, Failure> {
    if let Ok(address) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        for entry in address.split(';') {
            if let Some(rest) = entry.strip_prefix("unix:") {
                for pair in rest.split(',') {
                    if let Some(value) = pair.strip_prefix("path=") {
                        return Ok(PathBuf::from(percent_decode(value)));
                    }
                }
            }
        }
        return Err(env_fail(
            "DBUS_SESSION_BUS_ADDRESS has no unix:path= endpoint",
            "use a local Unix-socket session bus, or unset DBUS_SESSION_BUS_ADDRESS",
        ));
    }
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = PathBuf::from(runtime).join("bus");
        if path.exists() {
            return Ok(path);
        }
    }
    Err(env_fail(
        "no D-Bus session bus was found",
        "start a desktop session bus (DBUS_SESSION_BUS_ADDRESS) and retry",
    ))
}

struct Bus {
    stream: UnixStream,
    serial: u32,
}

impl Bus {
    fn connect() -> Result<Self, Failure> {
        let path = session_bus_path()?;
        let mut stream = UnixStream::connect(&path).map_err(|e| {
            env_fail(
                format!(
                    "cannot connect to the D-Bus session bus at {}: {e}",
                    path.display()
                ),
                "check that a desktop session bus is running",
            )
        })?;
        let uid = unsafe { getuid() };
        let uid_hex: String = uid
            .to_string()
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let auth = format!("\0AUTH EXTERNAL {uid_hex}\r\n");
        stream.write_all(auth.as_bytes()).map_err(|e| {
            env_fail(
                format!("D-Bus auth write failed: {e}"),
                "check the session bus",
            )
        })?;
        let reply = read_line(&mut stream).map_err(|e| {
            env_fail(
                format!("D-Bus auth read failed: {e}"),
                "check the session bus",
            )
        })?;
        if !reply.starts_with("OK") {
            return Err(env_fail(
                format!("D-Bus session bus rejected authentication: {reply}"),
                "check that this user owns the session bus",
            ));
        }
        stream.write_all(b"BEGIN\r\n").map_err(|e| {
            env_fail(
                format!("D-Bus auth begin failed: {e}"),
                "check the session bus",
            )
        })?;
        let mut bus = Self { stream, serial: 1 };
        bus.call_raw(
            "/org/freedesktop/DBus",
            DBUS_IFACE,
            "Hello",
            Some(DBUS_IFACE),
            "",
            Vec::new(),
        )
        .map_err(|e| {
            env_fail(
                format!("D-Bus Hello failed: {e}"),
                "check that the session bus is a working message bus",
            )
        })?;
        Ok(bus)
    }

    fn next_serial(&mut self) -> u32 {
        let serial = self.serial;
        self.serial = self.serial.wrapping_add(1).max(1);
        serial
    }

    fn call_raw(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        destination: Option<&str>,
        signature: &str,
        body: Vec<u8>,
    ) -> Result<Message, String> {
        let serial = self.next_serial();
        let message = Message::call(
            serial,
            path,
            interface,
            member,
            destination,
            signature,
            body,
        );
        self.stream
            .write_all(&encode_message(&message))
            .map_err(|e| e.to_string())?;
        loop {
            let Some(reply) = read_message(&mut self.stream).map_err(|e| e.to_string())? else {
                return Err("session bus closed the connection".into());
            };
            if reply.reply_serial != Some(serial) {
                continue;
            }
            if reply.kind == 3 {
                let detail = reply.decoder().string().unwrap_or_default();
                return Err(format!(
                    "{}: {detail}",
                    reply.error_name.unwrap_or_default()
                ));
            }
            return Ok(reply);
        }
    }

    fn send_io(&mut self, message: &Message) -> io::Result<()> {
        self.stream.write_all(&encode_message(message))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Header,
    Separator,
    Action,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MenuEntry {
    id: i32,
    label: String,
    enabled: bool,
    kind: EntryKind,
    action_index: Option<usize>,
    quit: bool,
}

// D-Bus click events carry an item ID, not the layout revision. Keep IDs
// through presentation-only changes, but never give a retired ID a new job.
fn same_dispatch(left: &TrayMenu, right: &TrayMenu) -> bool {
    left.items.len() == right.items.len()
        && left
            .items
            .iter()
            .zip(&right.items)
            .all(|(left, right)| match (left, right) {
                (TrayMenuItem::Header(_), TrayMenuItem::Header(_))
                | (TrayMenuItem::Separator, TrayMenuItem::Separator) => true,
                (
                    TrayMenuItem::Action {
                        action: a,
                        enabled: ae,
                        ..
                    },
                    TrayMenuItem::Action {
                        action: b,
                        enabled: be,
                        ..
                    },
                ) => a == b && ae == be,
                _ => false,
            })
}

struct TrayState {
    base: PathBuf,
    feedback: TrayFeedback,
    menu: Option<TrayMenu>,
    revision: u32,
    next_entry_id: i32,
    entries: Vec<MenuEntry>,
    actions: Vec<TrayAction>,
}

impl TrayState {
    fn new(base: &Path) -> Self {
        Self {
            base: base.to_path_buf(),
            feedback: TrayFeedback::default(),
            menu: None,
            revision: 0,
            next_entry_id: 1,
            entries: Vec::new(),
            actions: Vec::new(),
        }
    }

    fn rebuild(&mut self) -> Result<Option<u32>, Failure> {
        let next = match self.feedback.menu(&self.base) {
            Ok(menu) => menu,
            Err(failure) => TrayMenu {
                items: vec![TrayMenuItem::Header(format!("Separately: {failure}"))],
            },
        };
        if self.menu.as_ref() == Some(&next) {
            return Ok(None);
        }
        let preserved = self
            .menu
            .as_ref()
            .filter(|previous| same_dispatch(previous, &next))
            .and_then(|_| self.entries.first())
            .map(|entry| entry.id);
        let mut next_id = if let Some(first) = preserved {
            first
        } else {
            let first = self.next_entry_id;
            // Reserve the whole range before publishing; never wrap across an
            // ID retained by a client that is still displaying an old menu.
            self.next_entry_id = i32::try_from(next.items.len())
                .ok()
                .and_then(|count| count.checked_add(2)) // separator and Quit
                .and_then(|count| first.checked_add(count))
                .ok_or_else(|| {
                    env_fail("D-Bus tray menu item IDs exhausted", "restart the tray")
                })?;
            first
        };
        self.entries.clear();
        self.actions.clear();
        self.revision = self.revision.wrapping_add(1).max(1);
        for item in &next.items {
            match item {
                TrayMenuItem::Header(label) => {
                    self.entries.push(MenuEntry {
                        id: next_id,
                        label: label.clone(),
                        enabled: false,
                        kind: EntryKind::Header,
                        action_index: None,
                        quit: false,
                    });
                    next_id += 1;
                }
                TrayMenuItem::Separator => {
                    self.entries.push(MenuEntry {
                        id: next_id,
                        label: String::new(),
                        enabled: true,
                        kind: EntryKind::Separator,
                        action_index: None,
                        quit: false,
                    });
                    next_id += 1;
                }
                TrayMenuItem::Action {
                    label,
                    action,
                    enabled,
                } => {
                    let action_index = self.actions.len();
                    self.actions.push(action.clone());
                    self.entries.push(MenuEntry {
                        id: next_id,
                        label: label.clone(),
                        enabled: *enabled,
                        kind: EntryKind::Action,
                        action_index: Some(action_index),
                        quit: false,
                    });
                    next_id += 1;
                }
            }
        }
        self.entries.push(MenuEntry {
            id: next_id,
            label: String::new(),
            enabled: true,
            kind: EntryKind::Separator,
            action_index: None,
            quit: false,
        });
        next_id += 1;
        self.entries.push(MenuEntry {
            id: next_id,
            label: "Quit Separately".into(),
            enabled: true,
            kind: EntryKind::Action,
            action_index: None,
            quit: true,
        });
        self.menu = Some(next);
        Ok(Some(self.revision))
    }

    fn entry(&self, id: i32) -> Option<&MenuEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }
}

#[derive(Debug, Clone)]
enum PropValue {
    Str(String),
    Bool(bool),
    I32(i32),
    U32(u32),
    ObjPath(&'static str),
    StrArray(Vec<String>),
    Pixmap(Vec<(i32, i32, Vec<u8>)>),
}

type PropertyLookup = fn(&str) -> Option<PropValue>;
type PropertyTable = (&'static str, PropertyLookup, &'static [&'static str]);

fn sni_pixmaps() -> Vec<(i32, i32, Vec<u8>)> {
    let mut out = Vec::new();
    for size in [16u32, 32, 48] {
        let rgba = badge_rgba(size, DEFAULT_BADGE);
        let mut argb = Vec::with_capacity(rgba.len() * 4);
        for pixel in rgba {
            argb.push(pixel[3]);
            argb.push(pixel[0]);
            argb.push(pixel[1]);
            argb.push(pixel[2]);
        }
        out.push((size as i32, size as i32, argb));
    }
    out
}

fn sni_property(name: &str) -> Option<PropValue> {
    match name {
        "Category" => Some(PropValue::Str("ApplicationStatus".into())),
        "Id" => Some(PropValue::Str("separately".into())),
        "Title" => Some(PropValue::Str("Separately".into())),
        "Status" => Some(PropValue::Str("Active".into())),
        "WindowId" => Some(PropValue::I32(0)),
        "IconPixmap" => Some(PropValue::Pixmap(sni_pixmaps())),
        "Menu" => Some(PropValue::ObjPath(MENU_PATH)),
        "ItemIsMenu" => Some(PropValue::Bool(true)),
        _ => None,
    }
}

fn sni_property_names() -> &'static [&'static str] {
    &[
        "Category",
        "IconPixmap",
        "Id",
        "ItemIsMenu",
        "Menu",
        "Status",
        "Title",
        "WindowId",
    ]
}

fn menu_property(name: &str) -> Option<PropValue> {
    match name {
        // libdbusmenu starts batching clicks at v3. We implement individual
        // events only, so do not advertise batches we cannot dispatch.
        "Version" => Some(PropValue::U32(2)),
        "TextDirection" => Some(PropValue::Str("ltr".into())),
        "Status" => Some(PropValue::Str("normal".into())),
        "IconThemePath" => Some(PropValue::StrArray(Vec::new())),
        _ => None,
    }
}

fn menu_property_names() -> &'static [&'static str] {
    &["IconThemePath", "Status", "TextDirection", "Version"]
}

fn write_prop_value(enc: &mut Encoder, value: &PropValue) {
    match value {
        PropValue::Str(text) => enc.variant("s", 4, |e| e.string(text)),
        PropValue::Bool(flag) => enc.variant("b", 4, |e| e.boolean(*flag)),
        PropValue::I32(number) => enc.variant("i", 4, |e| e.i32(*number)),
        PropValue::U32(number) => enc.variant("u", 4, |e| e.u32(*number)),
        PropValue::ObjPath(path) => enc.variant("o", 4, |e| e.object_path(path)),
        PropValue::StrArray(items) => enc.variant("as", 4, |e| {
            e.array(4, |array| {
                for item in items {
                    array.string(item);
                }
            });
        }),
        PropValue::Pixmap(items) => enc.variant("a(iiay)", 4, |e| {
            e.array(8, |array| {
                for (width, height, data) in items {
                    array.align(8);
                    array.i32(*width);
                    array.i32(*height);
                    array.array(1, |bytes| bytes.buf.extend_from_slice(data));
                }
            });
        }),
    }
}

fn write_props_map(enc: &mut Encoder, props: &[(&'static str, PropValue)]) {
    enc.array(8, |entries| {
        for (name, value) in props {
            entries.align(8);
            entries.string(name);
            write_prop_value(entries, value);
        }
    });
}

fn all_props(
    names: &[&'static str],
    lookup: fn(&str) -> Option<PropValue>,
) -> Vec<(String, PropValue)> {
    names
        .iter()
        .filter_map(|name| lookup(name).map(|value| ((*name).to_string(), value)))
        .collect()
}

fn write_named_props(enc: &mut Encoder, props: &[(String, PropValue)]) {
    enc.array(8, |entries| {
        for (name, value) in props {
            entries.align(8);
            entries.string(name);
            write_prop_value(entries, value);
        }
    });
}

fn write_widget_props(enc: &mut Encoder, entry: Option<&MenuEntry>) {
    enc.array(8, |props| {
        if let Some(entry) = entry {
            match entry.kind {
                EntryKind::Header => {
                    props.align(8);
                    props.string("label");
                    props.variant("s", 4, |e| e.string(&entry.label));
                    props.align(8);
                    props.string("enabled");
                    props.variant("b", 4, |e| e.boolean(false));
                    props.align(8);
                    props.string("visible");
                    props.variant("b", 4, |e| e.boolean(true));
                }
                EntryKind::Separator => {
                    props.align(8);
                    props.string("type");
                    props.variant("s", 4, |e| e.string("separator"));
                    props.align(8);
                    props.string("visible");
                    props.variant("b", 4, |e| e.boolean(true));
                }
                EntryKind::Action => {
                    props.align(8);
                    props.string("label");
                    props.variant("s", 4, |e| e.string(&entry.label));
                    props.align(8);
                    props.string("enabled");
                    props.variant("b", 4, |e| e.boolean(entry.enabled));
                    props.align(8);
                    props.string("visible");
                    props.variant("b", 4, |e| e.boolean(true));
                }
            }
        } else {
            props.align(8);
            props.string("children-display");
            props.variant("s", 4, |e| e.string("submenu"));
            props.align(8);
            props.string("visible");
            props.variant("b", 4, |e| e.boolean(true));
        }
    });
}

fn write_widget(enc: &mut Encoder, id: i32, entry: Option<&MenuEntry>, children: &[&MenuEntry]) {
    enc.align(8);
    enc.i32(id);
    write_widget_props(enc, entry);
    enc.array(1, |kids| {
        for &child in children {
            kids.variant("(ia{sv}av)", 8, |item| {
                write_widget(item, child.id, Some(child), &[]);
            });
        }
    });
}

fn entry_props(entry: &MenuEntry) -> Vec<(&'static str, PropValue)> {
    match entry.kind {
        EntryKind::Header => vec![
            ("enabled", PropValue::Bool(false)),
            ("label", PropValue::Str(entry.label.clone())),
            ("visible", PropValue::Bool(true)),
        ],
        EntryKind::Separator => vec![
            ("type", PropValue::Str("separator".into())),
            ("visible", PropValue::Bool(true)),
        ],
        EntryKind::Action => vec![
            ("enabled", PropValue::Bool(entry.enabled)),
            ("label", PropValue::Str(entry.label.clone())),
            ("visible", PropValue::Bool(true)),
        ],
    }
}

fn entry_property(entry: &MenuEntry, name: &str) -> Option<PropValue> {
    entry_props(entry)
        .into_iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

fn root_property(name: &str) -> Option<PropValue> {
    match name {
        "children-display" => Some(PropValue::Str("submenu".into())),
        "visible" => Some(PropValue::Bool(true)),
        _ => None,
    }
}

fn read_i32_array(dec: &mut Decoder<'_>) -> Result<Vec<i32>, String> {
    dec.align(4)?;
    let length = dec.u32()? as usize;
    dec.align(4)?;
    let end = dec.pos + length;
    if end > dec.buf.len() {
        return Err("truncated D-Bus array".into());
    }
    let mut out = Vec::new();
    while dec.pos < end {
        out.push(dec.i32()?);
    }
    if dec.pos != end {
        return Err("misaligned D-Bus array".into());
    }
    Ok(out)
}

fn skip_string_array(dec: &mut Decoder<'_>) -> Result<(), String> {
    dec.align(4)?;
    let length = dec.u32()? as usize;
    dec.align(4)?;
    let end = dec.pos + length;
    if end > dec.buf.len() {
        return Err("truncated D-Bus array".into());
    }
    while dec.pos < end {
        let _ = dec.string()?;
    }
    if dec.pos != end {
        return Err("misaligned D-Bus array".into());
    }
    Ok(())
}

enum Outcome {
    None,
    Execute(TrayAction),
    Quit,
}

fn empty_reply(call: &Message, serial: u32) -> Message {
    Message::method_return(call, serial, "", Vec::new())
}
fn string_reply(call: &Message, serial: u32, signature: &str, value: &str) -> Message {
    let mut enc = Encoder::new();
    enc.string(value);
    Message::method_return(call, serial, signature, enc.into_vec())
}

fn error_reply(call: &Message, serial: u32, name: &str, detail: &str) -> Message {
    Message::error(call, serial, name, detail)
}

fn handle_call(call: &Message, state: &TrayState, serial: u32) -> (Message, Outcome) {
    let path = call.path.as_deref().unwrap_or("");
    let interface = call.interface.as_deref().unwrap_or("");
    let member = call.member.as_deref().unwrap_or("");

    if interface == PEER_IFACE {
        return match member {
            "Ping" => (empty_reply(call, serial), Outcome::None),
            "GetMachineId" => (
                string_reply(call, serial, "s", "00000000000000000000000000000000"),
                Outcome::None,
            ),
            _ => (
                error_reply(
                    call,
                    serial,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    member,
                ),
                Outcome::None,
            ),
        };
    }
    if interface == INTROSPECT_IFACE && member == "Introspect" {
        let xml = match path {
            ITEM_PATH => ITEM_XML,
            MENU_PATH => MENU_XML,
            "/" => ROOT_XML,
            _ => {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.UnknownObject",
                        path,
                    ),
                    Outcome::None,
                )
            }
        };
        return (string_reply(call, serial, "s", xml), Outcome::None);
    }
    if interface == PROPS_IFACE {
        let properties: PropertyTable = match path {
            ITEM_PATH => (
                SNI_IFACE,
                sni_property as PropertyLookup,
                sni_property_names(),
            ),
            MENU_PATH => (
                MENU_IFACE,
                menu_property as PropertyLookup,
                menu_property_names(),
            ),
            _ => {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.UnknownObject",
                        path,
                    ),
                    Outcome::None,
                )
            }
        };
        let (wanted_interface, lookup, names) = properties;
        return match member {
            "Get" => {
                let mut dec = call.decoder();
                let Ok(requested_interface) = dec.string() else {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "Get needs (ss)",
                        ),
                        Outcome::None,
                    );
                };
                let Ok(name) = dec.string() else {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "Get needs (ss)",
                        ),
                        Outcome::None,
                    );
                };
                if requested_interface.as_str() != wanted_interface {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.UnknownInterface",
                            &requested_interface,
                        ),
                        Outcome::None,
                    );
                }
                let Some(value) = lookup(&name) else {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.UnknownProperty",
                            &name,
                        ),
                        Outcome::None,
                    );
                };
                let mut enc = Encoder::new();
                write_prop_value(&mut enc, &value);
                (
                    Message::method_return(call, serial, "v", enc.into_vec()),
                    Outcome::None,
                )
            }
            "GetAll" => {
                let mut dec = call.decoder();
                let Ok(requested_interface) = dec.string() else {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "GetAll needs (s)",
                        ),
                        Outcome::None,
                    );
                };
                if requested_interface.as_str() != wanted_interface {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.UnknownInterface",
                            &requested_interface,
                        ),
                        Outcome::None,
                    );
                }
                let props = all_props(names, lookup);
                let mut enc = Encoder::new();
                write_named_props(&mut enc, &props);
                (
                    Message::method_return(call, serial, "a{sv}", enc.into_vec()),
                    Outcome::None,
                )
            }
            "Set" => (empty_reply(call, serial), Outcome::None),
            _ => (
                error_reply(
                    call,
                    serial,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    member,
                ),
                Outcome::None,
            ),
        };
    }

    if path == ITEM_PATH && interface == SNI_IFACE {
        return match member {
            "Activate" | "SecondaryActivate" | "ContextMenu" | "Scroll" => {
                (empty_reply(call, serial), Outcome::None)
            }
            _ => (
                error_reply(
                    call,
                    serial,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    member,
                ),
                Outcome::None,
            ),
        };
    }

    if path == MENU_PATH && interface == MENU_IFACE {
        return handle_menu_call(call, state, serial, member);
    }

    let error = if path == ITEM_PATH || path == MENU_PATH {
        "org.freedesktop.DBus.Error.UnknownMethod"
    } else {
        "org.freedesktop.DBus.Error.UnknownObject"
    };
    (
        error_reply(
            call,
            serial,
            error,
            if error.ends_with("UnknownObject") {
                path
            } else {
                member
            },
        ),
        Outcome::None,
    )
}

fn handle_menu_call(
    call: &Message,
    state: &TrayState,
    serial: u32,
    member: &str,
) -> (Message, Outcome) {
    match member {
        "GetLayout" => {
            let mut dec = call.decoder();
            let Ok(parent_id) = dec.i32() else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "GetLayout needs (iias)",
                    ),
                    Outcome::None,
                );
            };
            let _depth = dec.i32().unwrap_or(-1);
            let _ = skip_string_array(&mut dec);
            let mut enc = Encoder::new();
            enc.u32(state.revision);
            enc.align(8);
            if parent_id == 0 {
                let children: Vec<&MenuEntry> = state.entries.iter().collect();
                write_widget(&mut enc, 0, None, &children);
            } else if let Some(entry) = state.entry(parent_id) {
                write_widget(&mut enc, entry.id, Some(entry), &[]);
            } else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "unknown menu item id",
                    ),
                    Outcome::None,
                );
            }
            (
                Message::method_return(call, serial, "u(ia{sv}av)", enc.into_vec()),
                Outcome::None,
            )
        }
        "GetGroupProperties" => {
            let mut dec = call.decoder();
            let ids = match read_i32_array(&mut dec) {
                Ok(ids) => ids,
                Err(_) => {
                    return (
                        error_reply(
                            call,
                            serial,
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "GetGroupProperties needs (aias)",
                        ),
                        Outcome::None,
                    )
                }
            };
            let _ = skip_string_array(&mut dec);
            let wanted: Vec<i32> = if ids.is_empty() {
                std::iter::once(0)
                    .chain(state.entries.iter().map(|entry| entry.id))
                    .collect()
            } else {
                ids
            };
            let mut enc = Encoder::new();
            enc.array(8, |items| {
                for id in wanted {
                    if id == 0 {
                        items.align(8);
                        items.i32(0);
                        let props: [(&'static str, PropValue); 2] = [
                            ("children-display", PropValue::Str("submenu".into())),
                            ("visible", PropValue::Bool(true)),
                        ];
                        write_props_map(items, &props);
                    } else if let Some(entry) = state.entry(id) {
                        items.align(8);
                        items.i32(entry.id);
                        let props = entry_props(entry);
                        write_props_map(items, &props);
                    }
                }
            });
            (
                Message::method_return(call, serial, "a(ia{sv})", enc.into_vec()),
                Outcome::None,
            )
        }
        "GetProperty" => {
            let mut dec = call.decoder();
            let Ok(id) = dec.i32() else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "GetProperty needs (is)",
                    ),
                    Outcome::None,
                );
            };
            let Ok(name) = dec.string() else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "GetProperty needs (is)",
                    ),
                    Outcome::None,
                );
            };
            let value = if id == 0 {
                root_property(&name)
            } else if let Some(entry) = state.entry(id) {
                entry_property(entry, &name)
            } else {
                None
            };
            let Some(value) = value else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.UnknownProperty",
                        &name,
                    ),
                    Outcome::None,
                );
            };
            let mut enc = Encoder::new();
            write_prop_value(&mut enc, &value);
            (
                Message::method_return(call, serial, "v", enc.into_vec()),
                Outcome::None,
            )
        }
        "Event" => {
            let mut dec = call.decoder();
            let Ok(id) = dec.i32() else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Event needs (isvu)",
                    ),
                    Outcome::None,
                );
            };
            let Ok(event) = dec.string() else {
                return (
                    error_reply(
                        call,
                        serial,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Event needs (isvu)",
                    ),
                    Outcome::None,
                );
            };
            let outcome = if event == "clicked" {
                match state.entry(id) {
                    Some(entry) if entry.enabled && entry.quit => Outcome::Quit,
                    Some(entry) if entry.enabled => entry
                        .action_index
                        .and_then(|index| state.actions.get(index).cloned())
                        .map(Outcome::Execute)
                        .unwrap_or(Outcome::None),
                    _ => Outcome::None,
                }
            } else {
                Outcome::None
            };
            (empty_reply(call, serial), outcome)
        }
        "AboutToShow" => {
            let mut enc = Encoder::new();
            enc.boolean(false);
            (
                Message::method_return(call, serial, "b", enc.into_vec()),
                Outcome::None,
            )
        }
        _ => (
            error_reply(
                call,
                serial,
                "org.freedesktop.DBus.Error.UnknownMethod",
                member,
            ),
            Outcome::None,
        ),
    }
}

pub fn run(base: &Path) -> Result<(), Failure> {
    let mut state = TrayState::new(base);
    state.rebuild()?;
    let mut bus = Bus::connect()?;
    let service_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let mut name_body = Encoder::new();
    name_body.string(&service_name);
    name_body.u32(0);
    bus.call_raw(
        "/org/freedesktop/DBus",
        DBUS_IFACE,
        "RequestName",
        Some(DBUS_IFACE),
        "su",
        name_body.into_vec(),
    )
    .map_err(|e| {
        env_fail(
            format!("could not own the tray service name {service_name}: {e}"),
            "check that the session bus allows owning names",
        )
    })?;

    let mut register_body = Encoder::new();
    register_body.string(&service_name);
    bus.call_raw(
        WATCHER_PATH,
        WATCHER_IFACE,
        "RegisterStatusNotifierItem",
        Some(WATCHER_DEST),
        "s",
        register_body.into_vec(),
    )
    .map_err(|e| {
        env_fail(
            format!("StatusNotifierWatcher registration failed: {e}"),
            "start KDE Plasma, XFCE, or a GNOME AppIndicator host, then retry separately tray",
        )
    })?;

    let mut reader = bus.stream.try_clone().map_err(|e| {
        env_fail(
            format!("cannot read the D-Bus tray connection: {e}"),
            "check the session bus",
        )
    })?;
    let (message_tx, message_rx) = mpsc::channel::<Result<Message, String>>();
    thread::spawn(move || loop {
        match read_message(&mut reader) {
            Ok(Some(message)) => {
                if message_tx.send(Ok(message)).is_err() {
                    break;
                }
            }
            Ok(None) => {
                let _ = message_tx.send(Err("session bus closed".into()));
                break;
            }
            Err(error) => {
                let _ = message_tx.send(Err(error.to_string()));
                break;
            }
        }
    });
    let mut running = true;
    while running {
        match message_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Ok(call)) => {
                if call.kind != 1 {
                    continue;
                }
                let serial = bus.next_serial();
                let (reply, outcome) = handle_call(&call, &state, serial);
                if bus.send_io(&reply).is_err() {
                    break;
                }
                match outcome {
                    Outcome::None => {}
                    Outcome::Quit => running = false,
                    Outcome::Execute(action) => {
                        state.feedback.dispatch(state.base.clone(), action);
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some(revision) = state.rebuild()? {
            let mut body = Encoder::new();
            body.u32(revision);
            body.i32(0);
            let signal = Message::signal(
                bus.next_serial(),
                MENU_PATH,
                MENU_IFACE,
                "LayoutUpdated",
                "ui",
                body.into_vec(),
            );
            if bus.send_io(&signal).is_err() {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_tray_error_updates_menu_without_reviving_older_workers() {
        let mut state = empty_state("feedback");
        let action = TrayAction::Launch {
            app: "cursor".into(),
            profile: "work".into(),
        };
        let older = state.feedback.begin();
        let newer = state.feedback.begin();
        let failed = || {
            Err(Failure::EnvUnsupported {
                missing: "the app exited with status 7".into(),
                fix: "try from terminal".into(),
            })
        };
        state.feedback.complete(&older, &action, failed());
        assert_eq!(state.rebuild().unwrap(), None);
        state.feedback.complete(&newer, &action, failed());
        assert!(state.rebuild().unwrap().is_some());
        assert!(state.menu.as_ref().unwrap().items.iter().any(|item| matches!(
            item, TrayMenuItem::Header(text) if text == "Launch cursor/work failed: the app exited with status 7"
        )));
        let newest = state.feedback.begin();
        state.feedback.complete(&newest, &action, Ok(()));
        state.feedback.complete(&newer, &action, failed());
        assert!(state.rebuild().unwrap().is_some());
        assert!(!state
            .menu
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|item| matches!(
                item, TrayMenuItem::Header(text) if text.contains("exited with status")
            )));
    }

    #[test]
    fn string_and_variant_roundtrip() {
        let mut enc = Encoder::new();
        enc.string("hello");
        enc.variant("s", 4, |e| e.string("world"));
        enc.variant("b", 4, |e| e.boolean(true));
        enc.variant("u", 4, |e| e.u32(42));
        let bytes = enc.into_vec();
        let mut dec = Decoder::new(&bytes, false);
        assert_eq!(dec.string().unwrap(), "hello");
        assert_eq!(dec.signature().unwrap(), "s");
        assert_eq!(dec.string().unwrap(), "world");
        assert_eq!(dec.signature().unwrap(), "b");
        assert_ne!(dec.u32().unwrap(), 0);
        assert_eq!(dec.signature().unwrap(), "u");
        assert_eq!(dec.u32().unwrap(), 42);
        assert_eq!(dec.remaining(), 0);
    }

    #[test]
    fn message_roundtrip_preserves_header_and_body() {
        let mut body = Encoder::new();
        body.u32(7);
        body.i32(0);
        let message = Message::signal(
            3,
            MENU_PATH,
            MENU_IFACE,
            "LayoutUpdated",
            "ui",
            body.into_vec(),
        );
        let encoded = encode_message(&message);
        let mut cursor = io::Cursor::new(encoded);
        let decoded = read_message(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded.kind, 4);
        assert_eq!(decoded.serial, 3);
        assert_eq!(decoded.path.as_deref(), Some(MENU_PATH));
        assert_eq!(decoded.interface.as_deref(), Some(MENU_IFACE));
        assert_eq!(decoded.member.as_deref(), Some("LayoutUpdated"));
        assert_eq!(decoded.signature, "ui");
        let mut dec = decoded.decoder();
        assert_eq!(dec.u32().unwrap(), 7);
        assert_eq!(dec.i32().unwrap(), 0);
    }

    #[test]
    fn widget_layout_has_valid_canonical_alignment() {
        let state = {
            let mut state = TrayState::new(Path::new("/tmp/separately-tray-test"));
            state.menu = Some(TrayMenu::default());
            state.revision = 1;
            state.entries.push(MenuEntry {
                id: 1,
                label: "Launch Cursor (work)".into(),
                enabled: true,
                kind: EntryKind::Action,
                action_index: None,
                quit: false,
            });
            state
        };
        let mut enc = Encoder::new();
        enc.u32(state.revision);
        let children: Vec<&MenuEntry> = state.entries.iter().collect();
        write_widget(&mut enc, 0, None, &children);
        let body = enc.into_vec();
        assert!(body.len() > 8);
        let mut dec = Decoder::new(&body, false);
        assert_eq!(dec.u32().unwrap(), 1);
        dec.align(8).unwrap();
        assert_eq!(dec.i32().unwrap(), 0);
        assert!(dec.u32().unwrap() > 0);
        let _ = dec;
    }

    fn empty_state(tag: &str) -> TrayState {
        let base = std::env::temp_dir().join(format!(
            "separately-tray-handler-{tag}-{}",
            std::process::id()
        ));
        let mut state = TrayState::new(&base);
        assert_eq!(state.rebuild().unwrap(), Some(1));
        state
    }

    fn invoke(
        member: &str,
        interface: &str,
        path: &str,
        signature: &str,
        body: Vec<u8>,
        state: &TrayState,
    ) -> (Message, Outcome) {
        let call = Message::call(1, path, interface, member, None, signature, body);
        handle_call(&call, state, 2)
    }

    fn body_contains(body: &[u8], needle: &[u8]) -> bool {
        body.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn properties_get_and_get_all_return_sni_values() {
        let state = empty_state("props");
        let mut body = Encoder::new();
        body.string(SNI_IFACE);
        body.string("Status");
        let (reply, _) = invoke("Get", PROPS_IFACE, ITEM_PATH, "ss", body.into_vec(), &state);
        assert_eq!(reply.kind, 2);
        assert_eq!(reply.signature, "v");
        let mut dec = reply.decoder();
        assert_eq!(dec.signature().unwrap(), "s");
        assert_eq!(dec.string().unwrap(), "Active");

        let mut body = Encoder::new();
        body.string(SNI_IFACE);
        let (reply, _) = invoke(
            "GetAll",
            PROPS_IFACE,
            ITEM_PATH,
            "s",
            body.into_vec(),
            &state,
        );
        assert_eq!(reply.kind, 2);
        assert_eq!(reply.signature, "a{sv}");
        for key in [b"Category".as_slice(), b"Title", b"Menu", b"IconPixmap"] {
            assert!(body_contains(&reply.body, key));
        }

        let mut body = Encoder::new();
        body.string(MENU_IFACE);
        body.string("Version");
        let (reply, _) = invoke("Get", PROPS_IFACE, MENU_PATH, "ss", body.into_vec(), &state);
        assert_eq!(reply.kind, 2);
        let mut dec = reply.decoder();
        assert_eq!(dec.signature().unwrap(), "u");
        assert_eq!(dec.u32().unwrap(), 2);
    }

    #[test]
    fn libdbusmenu_client_click_uses_the_advertised_transport() {
        let state = empty_state("libdbusmenu-negotiation");
        let id = state
            .entries
            .iter()
            .find(|entry| entry.label.starts_with("Create Cursor"))
            .unwrap()
            .id;
        let mut props = Encoder::new();
        props.string(MENU_IFACE);
        props.string("Version");
        let (reply, _) = invoke(
            "Get",
            PROPS_IFACE,
            MENU_PATH,
            "ss",
            props.into_vec(),
            &state,
        );
        let mut version = reply.decoder();
        assert_eq!(version.signature().unwrap(), "u");
        let version = version.u32().unwrap();

        let mut event = Encoder::new();
        let write = |out: &mut Encoder| {
            out.i32(id);
            out.string("clicked");
            out.variant("i", 4, |v| v.i32(0));
            out.u32(0);
        };
        // libdbusmenu's GTK client, used by XFCE, groups even a lone click
        // when the server advertises version 3 or above.
        let (method, signature) = if version >= 3 {
            event.array(8, write);
            ("EventGroup", "a(isvu)")
        } else {
            write(&mut event);
            ("Event", "isvu")
        };
        let (reply, outcome) = invoke(
            method,
            MENU_IFACE,
            MENU_PATH,
            signature,
            event.into_vec(),
            &state,
        );
        assert_eq!(reply.kind, 2);
        assert!(
            matches!(outcome, Outcome::Execute(TrayAction::Create { app, profile }) if app == "cursor" && profile == "work"),
            "advertised version {version} silently dropped the libdbusmenu {method} click"
        );

        // A client ignoring capability negotiation must get a real error,
        // not a successful acknowledgement for an action we won't execute.
        for (member, signature) in [("EventGroup", "a(isvu)"), ("AboutToShowGroup", "ai")] {
            assert!(!MENU_XML.contains(member));
            let (reply, outcome) =
                invoke(member, MENU_IFACE, MENU_PATH, signature, Vec::new(), &state);
            assert_eq!(
                reply.error_name.as_deref(),
                Some("org.freedesktop.DBus.Error.UnknownMethod")
            );
            assert!(matches!(outcome, Outcome::None));
        }
    }

    #[test]
    fn stale_tray_event_cannot_purge_a_different_profile_after_refresh() {
        let mut state = empty_state("stale-purge");
        std::fs::create_dir(&state.base).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(state.base.clone());
        let mut catalog = std::collections::BTreeMap::new();
        let mut register = |base: &Path, profile: &str| {
            let data = crate::profile_dir(base, "vscode", profile).join("data");
            std::fs::create_dir_all(&data).unwrap();
            let note = data.join("note.txt");
            std::fs::write(&note, profile).unwrap();
            catalog.insert(
                ("vscode".into(), profile.into()),
                crate::Entry {
                    app: "vscode".into(),
                    profile: profile.into(),
                    badge: None,
                    proxy: None,
                    links: Default::default(),
                    link_mode: None,
                    oauth_acknowledged: false,
                    status: crate::Status::Tested,
                },
            );
            crate::save_store(base, &catalog).unwrap();
            note
        };
        let beta_note = register(&state.base, "beta");
        // D-Bus clients see the tray layout before another process adds alpha.
        assert!(state.rebuild().unwrap().is_some());
        let purge_id = |state: &TrayState, profile: &str| {
            let suffix = format!("({profile})");
            state
                .entries
                .iter()
                .find(|entry| entry.label.starts_with("Purge ") && entry.label.ends_with(&suffix))
                .unwrap()
                .id
        };
        let old_beta = purge_id(&state, "beta");
        let mut layout = Encoder::new();
        layout.i32(0);
        layout.i32(-1);
        layout.array(4, |_| {});
        let (layout, _) = invoke(
            "GetLayout",
            MENU_IFACE,
            MENU_PATH,
            "iias",
            layout.into_vec(),
            &state,
        );
        assert!(body_contains(
            &layout.body,
            state.entry(old_beta).unwrap().label.as_bytes()
        ));
        let alpha_note = register(&state.base, "alpha");
        assert!(state.rebuild().unwrap().is_some());

        let click = |state: &TrayState, id| {
            let mut body = Encoder::new();
            body.i32(id);
            body.string("clicked");
            body.variant("i", 4, |v| v.i32(0));
            body.u32(0);
            let call = Message::call(
                4,
                MENU_PATH,
                MENU_IFACE,
                "Event",
                None,
                "isvu",
                body.into_vec(),
            );
            let wire = encode_message(&call);
            let decoded = read_message(&mut io::Cursor::new(wire)).unwrap().unwrap();
            let (reply, outcome) = handle_call(&decoded, state, 5);
            assert_eq!(reply.kind, 2);
            outcome
        };
        let stale = click(&state, old_beta);
        if let Outcome::Execute(ref action) = stale {
            // This only touches the fixture's two synthetic profiles. This is
            // the same core call the Linux tray would have made to purge it.
            execute_tray_action(&state.base, action).unwrap();
        }
        assert_eq!(
            std::fs::read(&alpha_note).ok().as_deref(),
            Some(b"alpha".as_slice()),
            "the stale beta click purged the separate alpha profile"
        );
        assert!(matches!(stale, Outcome::None));
        assert_eq!(std::fs::read(&beta_note).unwrap(), b"beta");

        let current_beta = purge_id(&state, "beta");
        std::fs::write(&beta_note, b"beta has new local data").unwrap();
        assert!(state.rebuild().unwrap().is_some());
        assert_eq!(
            purge_id(&state, "beta"),
            current_beta,
            "a disk usage label change alone must not invalidate what's clickable"
        );
        assert!(matches!(
            click(&state, current_beta),
            Outcome::Execute(TrayAction::Purge { .. })
        ));
        crate::lock_profile(&state.base, "vscode", "beta", std::process::id()).unwrap();
        assert!(state.rebuild().unwrap().is_some());
        let disabled_beta = purge_id(&state, "beta");
        assert!(matches!(click(&state, current_beta), Outcome::None));
        assert!(matches!(click(&state, disabled_beta), Outcome::None));
        crate::unlock_profile(&state.base, "vscode", "beta").unwrap();
        assert!(state.rebuild().unwrap().is_some());
        assert!(matches!(click(&state, current_beta), Outcome::None));
        let Outcome::Execute(action @ TrayAction::Purge { .. }) =
            click(&state, purge_id(&state, "beta"))
        else {
            panic!("a freshly shown, stopped beta should be actionable");
        };
        execute_tray_action(&state.base, &action).unwrap();
        assert!(!beta_note.exists());
        assert_eq!(std::fs::read(&alpha_note).unwrap(), b"alpha");
    }

    #[test]
    fn menu_layout_properties_and_click_events() {
        let state = empty_state("menu");
        let mut body = Encoder::new();
        body.i32(0);
        body.i32(-1);
        body.array(4, |_| {});
        let (reply, _) = invoke(
            "GetLayout",
            MENU_IFACE,
            MENU_PATH,
            "iias",
            body.into_vec(),
            &state,
        );
        assert_eq!(reply.kind, 2);
        assert_eq!(reply.signature, "u(ia{sv}av)");
        let mut dec = reply.decoder();
        assert_eq!(dec.u32().unwrap(), 1);
        dec.align(8).unwrap();
        assert_eq!(dec.i32().unwrap(), 0);
        assert!(dec.u32().unwrap() > 0);

        let create = state
            .entries
            .iter()
            .find(|entry| entry.label.contains("Create Cursor"))
            .unwrap();
        let mut body = Encoder::new();
        body.i32(create.id);
        body.string("label");
        let (reply, _) = invoke(
            "GetProperty",
            MENU_IFACE,
            MENU_PATH,
            "is",
            body.into_vec(),
            &state,
        );
        assert_eq!(reply.kind, 2);
        assert_eq!(reply.signature, "v");
        let mut dec = reply.decoder();
        assert_eq!(dec.signature().unwrap(), "s");
        assert!(dec.string().unwrap().contains("Create Cursor"));

        let mut body = Encoder::new();
        body.i32(create.id);
        body.string("clicked");
        let (reply, outcome) = invoke(
            "Event",
            MENU_IFACE,
            MENU_PATH,
            "isvu",
            body.into_vec(),
            &state,
        );
        assert_eq!(reply.kind, 2);
        match outcome {
            Outcome::Execute(TrayAction::Create { app, profile }) => {
                assert_eq!(app, "cursor");
                assert_eq!(profile, "work");
            }
            _ => panic!("expected a create action"),
        }

        let quit = state.entries.iter().find(|entry| entry.quit).unwrap();
        let mut body = Encoder::new();
        body.i32(quit.id);
        body.string("clicked");
        let (_, outcome) = invoke(
            "Event",
            MENU_IFACE,
            MENU_PATH,
            "isvu",
            body.into_vec(),
            &state,
        );
        assert!(matches!(outcome, Outcome::Quit));

        let mut body = Encoder::new();
        body.i32(0);
        body.string("missing");
        let (reply, _) = invoke(
            "GetProperty",
            MENU_IFACE,
            MENU_PATH,
            "is",
            body.into_vec(),
            &state,
        );
        assert_eq!(reply.kind, 3);
        assert_eq!(
            reply.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.UnknownProperty")
        );
    }
}
