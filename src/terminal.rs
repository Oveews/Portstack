use crate::{Stack, catalog};
use anyhow::{Result, ensure};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    sync::{Arc, Mutex},
    thread,
};
type Input = Arc<Mutex<Box<dyn Write + Send>>>;
struct CursorReports(Input);
impl vt100::Callbacks for CursorReports {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        _: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        code: char,
    ) {
        // ConPTY requests the cursor position before emitting the first prompt.
        if code == 'n' && params == [&[6u16][..]] {
            let (row, col) = screen.cursor_position();
            if let Ok(mut w) = self.0.lock() {
                // Send a single VT response in a single pipe write.
                let response = format!("\x1b[{};{}R", row + 1, col + 1);
                let _ = w.write_all(response.as_bytes());
            }
        }
    }
}
pub struct Terminal {
    writer: Input,
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    screen: Arc<Mutex<String>>,
}
impl Terminal {
    pub fn open(stack: &Stack) -> Result<Self> {
        let pair = native_pty_system().openpty(PtySize {
            rows: 32,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut c = CommandBuilder::new(catalog::sys("cmd.exe"));
        c.args(["/D", "/K"]);
        c.cwd(stack.root.join("www"));
        for (k, v) in stack.environment()? {
            c.env(k, v)
        }
        let mut child = pair.slave.spawn_command(c)?;
        if let Some(pid) = child.process_id() {
            if let Err(e) = stack.record_terminal(pid) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        }
        drop(pair.slave);
        let mut read = pair.master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let replies = CursorReports(writer.clone());
        let screen = Arc::new(Mutex::new(String::new()));
        let output = screen.clone();
        thread::spawn(move || {
            let mut parser = vt100::Parser::new_with_callbacks(32, 100, 0, replies);
            let mut buf = [0u8; 8192];
            while let Ok(n) = read.read(&mut buf) {
                if n == 0 {
                    break;
                }
                parser.process(&buf[..n]);
                if let Ok(mut t) = output.lock() {
                    *t = parser.screen().contents();
                }
            }
            if let Ok(mut t) = output.lock() {
                t.push_str("\n[Shell closed]");
            }
        });
        Ok(Self {
            writer,
            child,
            _master: pair.master,
            screen,
        })
    }
    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        ensure!(
            self.child.try_wait()?.is_none(),
            "The shell has exited. Open a new session."
        );
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }
    pub fn screen(&self) -> String {
        self.screen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn ended(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_cmd_runs_and_preserves_environment() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("www"))?;
        let stack = Stack {
            root: dir.path().to_owned(),
        };
        let mut terminal = Terminal::open(&stack)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !terminal.screen().contains("(portstack)") && std::time::Instant::now() < deadline {
            thread::sleep(std::time::Duration::from_millis(50));
        }
        ensure!(
            terminal.screen().contains("(portstack)"),
            "Empty initial prompt"
        );
        terminal.send(b"set PORTSTACK_CONPTY_TEST=ok\r")?;
        terminal.send(b"echo terminal-%PORTSTACK_CONPTY_TEST%\r")?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < until {
            if terminal.screen().contains("terminal-ok") {
                return Ok(());
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
        anyhow::bail!(
            "Timed out waiting for command output: {}",
            terminal.screen()
        )
    }
}
