//! The console of this process (Windows): what a person typed there and what
//! they see.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, RawHandle};

/// `INPUT_RECORD` of a key, as `wincon.h` lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct KeyRecord {
    /// `EventType`, and two bytes the union after it is aligned with.
    kind: u16,
    _aligned: u16,
    is_down: i32,
    repeats: u16,
    key: u16,
    scan: u16,
    character: u16,
    control: u32,
}

/// `CONSOLE_SCREEN_BUFFER_INFO`.
#[repr(C)]
#[derive(Default)]
struct Screen {
    size: [i16; 2],
    cursor: [i16; 2],
    attributes: u16,
    window: [i16; 4],
    largest_window: [i16; 2],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetConsoleMode(console: RawHandle, mode: *mut u32) -> i32;
    fn FlushConsoleInputBuffer(input: RawHandle) -> i32;
    fn PeekNamedPipe(
        pipe: RawHandle,
        buffer: *mut c_void,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
    fn GetComputerNameExW(kind: i32, buffer: *mut u16, size: *mut u32) -> i32;
    fn WriteConsoleInputW(
        input: RawHandle,
        records: *const KeyRecord,
        length: u32,
        written: *mut u32,
    ) -> i32;
    fn GetConsoleScreenBufferInfo(output: RawHandle, info: *mut Screen) -> i32;
    // COORD goes by value: two numbers of 16 bits, the column in the low one.
    fn SetConsoleScreenBufferSize(output: RawHandle, size: u32) -> i32;
    fn ReadConsoleOutputCharacterW(
        output: RawHandle,
        buffer: *mut u16,
        length: u32,
        from: u32,
        read: *mut u32,
    ) -> i32;
}

fn done(answer: i32) -> io::Result<()> {
    match answer {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// A `COORD`, as it goes by value.
fn at([column, row]: [i16; 2]) -> u32 {
    u32::from(column as u16) | u32::from(row as u16) << 16
}

/// Is `handle` a console, and not a pipe or a file?
pub fn is_console(handle: &impl AsRawHandle) -> bool {
    let mut mode = 0;
    // SAFETY: the handle is borrowed and so open, and `mode` is a live number
    // that the call writes.
    unsafe { GetConsoleMode(handle.as_raw_handle(), &mut mode) != 0 }
}

/// Drop what was typed at `terminal` and not read yet. The terminal of Git
/// for Windows is no console but a pipe, and what is in that is dropped too.
pub fn drop_typed(terminal: &impl AsHandle) -> io::Result<()> {
    let terminal = terminal.as_handle();
    if is_console(&terminal) {
        // SAFETY: the handle is borrowed and so open, and the call touches no
        // memory of this process.
        return done(unsafe { FlushConsoleInputBuffer(terminal.as_raw_handle()) });
    }
    let mut waiting = 0;
    // SAFETY: the handle is open. Without a buffer the call only writes the
    // one number it is given an address for; the others may be null.
    done(unsafe {
        PeekNamedPipe(
            terminal.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut waiting,
            std::ptr::null_mut(),
        )
    })?;
    if waiting > 0 {
        let pipe = File::from(terminal.try_clone_to_owned()?);
        io::copy(&mut io::Read::take(pipe, waiting.into()), &mut io::sink())?;
    }
    Ok(())
}

/// `socket.gethostname()`: what this machine is called in a network.
pub fn computer_name() -> io::Result<String> {
    const PHYSICAL_DNS_HOSTNAME: i32 = 5;
    // No name of this kind is longer than 63.
    let mut name = [0_u16; 256];
    let mut length = name.len() as u32;
    // SAFETY: `name` is a live, writable buffer of the length passed, which
    // the call writes within and then says how much of it.
    done(unsafe { GetComputerNameExW(PHYSICAL_DNS_HOSTNAME, name.as_mut_ptr(), &mut length) })?;
    Ok(String::from_utf16_lossy(
        &name[..(length as usize).min(name.len())],
    ))
}

/// This process's own console, for a program that sits at it in a person's
/// place, as the tests of the commands do.
pub struct Console {
    input: File,
    output: File,
}

impl Console {
    /// The console this process has, so many `columns` wide and `rows` long.
    pub fn sized(columns: i16, rows: i16) -> io::Result<Console> {
        let open = |name| File::options().read(true).write(true).open(name);
        let console = Console {
            input: open("CONIN$")?,
            output: open("CONOUT$")?,
        };
        // SAFETY: the handle is open, and the other argument a number.
        done(unsafe {
            SetConsoleScreenBufferSize(console.output.as_raw_handle(), at([columns, rows]))
        })?;
        Ok(console)
    }

    /// What a program that runs at it is given to read from and to write to.
    pub fn ends(&self) -> io::Result<(File, File)> {
        Ok((self.input.try_clone()?, self.output.try_clone()?))
    }

    /// Type `text` on its keyboard.
    pub fn types(&self, text: &str) -> io::Result<()> {
        const KEY_EVENT: u16 = 1;
        const RETURN: u16 = 0x0d;
        let mut records = Vec::new();
        for unit in text.replace('\n', "\r").encode_utf16() {
            for is_down in [1, 0] {
                records.push(KeyRecord {
                    kind: KEY_EVENT,
                    _aligned: 0,
                    is_down,
                    repeats: 1,
                    key: if unit == RETURN { RETURN } else { 0 },
                    scan: 0,
                    character: unit,
                    control: 0,
                });
            }
        }
        let (mut written, length) = (0, records.len() as u32);
        // SAFETY: the handle is open, `records` is a live array of the length
        // passed and is only read, and `written` is a live number.
        done(unsafe {
            WriteConsoleInputW(
                self.input.as_raw_handle(),
                records.as_ptr(),
                length,
                &mut written,
            )
        })
    }

    /// All that stands on it down to the cursor, and whether the cursor is
    /// behind `prompt`, on a line that `prompt` ends.
    pub fn shows(&self, prompt: &str) -> io::Result<(String, bool)> {
        let mut screen = Screen::default();
        // SAFETY: the handle is open and `screen` a live struct of the layout
        // the call fills.
        done(unsafe { GetConsoleScreenBufferInfo(self.output.as_raw_handle(), &mut screen) })?;
        let [column, last] = screen.cursor;
        let mut lines = Vec::new();
        for row in 0..=last {
            let mut line = vec![0_u16; usize::try_from(screen.size[0]).unwrap_or(0)];
            let (mut read, length) = (0, line.len() as u32);
            // SAFETY: the handle is open, `line` is a live, writable buffer of
            // the length passed and `read` a live number.
            done(unsafe {
                ReadConsoleOutputCharacterW(
                    self.output.as_raw_handle(),
                    line.as_mut_ptr(),
                    length,
                    at([0, row]),
                    &mut read,
                )
            })?;
            line.truncate(read as usize);
            if row == last {
                line.truncate(usize::try_from(column).unwrap_or(0));
            }
            lines.push(String::from_utf16_lossy(&line));
        }
        let asks = lines.last().is_some_and(|line| line.ends_with(prompt));
        for line in &mut lines {
            line.truncate(line.trim_end().len());
        }
        Ok((lines.join("\n"), asks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn what_was_typed_into_a_pipe_is_dropped() {
        let (mut from, mut to) = io::pipe().expect("a pipe");
        assert!(!is_console(&from));
        drop_typed(&from).expect("nothing to drop");
        to.write_all(b"yes\nyes\n").expect("written");
        drop_typed(&from).expect("dropped");
        to.write_all(b"no\n").expect("written");
        drop(to);
        let mut left = String::new();
        from.read_to_string(&mut left).expect("read");
        assert_eq!(left, "no\n");
    }

    #[test]
    fn this_machine_has_a_name() {
        let name = computer_name().expect("a name");
        assert!(!name.is_empty() && !name.contains('\0'), "{name:?}");
    }

    #[test]
    fn records_have_the_size_that_the_system_reads() {
        assert_eq!(size_of::<KeyRecord>(), 20);
        assert_eq!(size_of::<Screen>(), 22);
        assert_eq!(at([3, 7]), 3 | 7 << 16);
    }
}
