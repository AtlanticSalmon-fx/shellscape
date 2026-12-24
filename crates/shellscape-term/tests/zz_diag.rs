#![cfg(windows)]
use shellscape_core::*;
use shellscape_pty::*;
use shellscape_term::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
type Buf = Arc<Mutex<Vec<u8>>>;
struct Tee(LocalPty, Buf);
struct R(Box<dyn Read + Send>, Buf);
impl Read for R {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(b)?;
        self.1.lock().unwrap().extend_from_slice(&b[..n]);
        Ok(n)
    }
}
impl Transport for Tee {
    fn kind(&self) -> TransportKind { self.0.kind() }
    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        Ok(Box::new(R(self.0.take_reader()?, self.1.clone())))
    }
    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> { self.0.take_writer() }
    fn resize(&mut self, s: WindowSize) -> Result<(), TransportError> { self.0.resize(s) }
    fn kill(&mut self) { self.0.kill() }
}
fn show(s: &TermSession, b: &Buf, what: &str) {
    let raw = std::mem::take(&mut *b.lock().unwrap());
    println!("==== {what}\nraw: {}", String::from_utf8_lossy(&raw).escape_debug());
    let snap = s.snapshot();
    println!("live_top {} cursor_line {}", snap.live_top, snap.cursor_line);
    for r in 0..snap.rows { println!("{:3}|{}", snap.live_top + r as i64, snap.row_text(r)); }
    for b in s.blocks() { println!("block {:?} p={} o={:?} e={:?} {:?}", b.id.0, b.prompt_line, b.output_line, b.end_line, b.command); }
}
#[test]
fn diag() {
    for (shell, rows, tall) in [("pwsh.exe", 16, 0), ("powershell.exe", 16, 0), ("pwsh.exe", 16, 30)] {
        let size = WindowSize::cells(100, rows);
        let pty = LocalPty::spawn(PtyOptions { program: Some(shell.into()), args: vec![], shell_integration: true, ..Default::default() }, size).unwrap();
        let buf: Buf = Default::default();
        let s = TermSession::spawn(SessionId(1), Box::new(Tee(pty, buf.clone())), SessionConfig { size, ..Default::default() }, Arc::new(|_e: CoreEvent| {})).unwrap();
        let w = Duration::from_millis(1500);
        std::thread::sleep(Duration::from_secs(8));
        show(&s, &buf, &format!("{shell} start"));
        if tall > 0 { s.write(format!("1..{tall}\r").as_bytes()).unwrap(); std::thread::sleep(w); }
        s.write(b"Write-Output aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r").unwrap(); std::thread::sleep(w);
        s.write(b"echo two\r").unwrap(); std::thread::sleep(w);
        s.write(b"echo three\r").unwrap(); std::thread::sleep(w);
        show(&s, &buf, "before");
        for (c, r) in [(50, rows), (100, rows), (100, rows - 4), (100, rows), (40, rows - 2)] {
            s.resize(WindowSize::cells(c, r)).unwrap(); std::thread::sleep(w);
            show(&s, &buf, &format!("{shell} tall={tall} resized {c}x{r}"));
        }
        s.write(b"echo four\r").unwrap(); std::thread::sleep(w);
        show(&s, &buf, "after typing");
        s.close();
    }
}
