use std::io::{Error, Read, Write};
use std::net::TcpStream;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

const HANG: Duration = Duration::from_secs(600);
const READY: &[u8] = b"ready";

fn main() -> Result<ExitCode, Error> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let mut stdout = std::io::stdout();
    match args.as_slice() {
        ["args", rest @ ..] => stdout.write_all(rest.join("\n").as_bytes())?,
        ["env", name] => {
            let value = std::env::var(name).unwrap_or_else(|_| "unset".to_owned());
            stdout.write_all(value.as_bytes())?;
        }
        ["echo"] => {
            let mut input = Vec::new();
            std::io::stdin().read_to_end(&mut input)?;
            stdout.write_all(&input)?;
        }
        ["fail", text] => {
            stdout.write_all(text.as_bytes())?;
            std::io::stderr().write_all(b"failed on purpose")?;
            return Ok(ExitCode::from(3));
        }
        ["count", lines] => {
            for line in 0..lines.parse().map_err(Error::other)? {
                let line: u32 = line;
                writeln!(stdout, "line {line}")?;
            }
        }
        ["hang"] => std::thread::sleep(HANG),
        ["hang", address] => hang(address)?,
        ["hang-with-child", address] => {
            start_child(address)?;
            stdout.write_all(b"started")?;
            stdout.flush()?;
            std::thread::sleep(HANG);
        }
        ["leave-child", address] => {
            start_child(address)?;
            stdout.write_all(b"left")?;
        }
        _ => return Err(Error::other(format!("unknown arguments: {args:?}"))),
    }
    Ok(ExitCode::SUCCESS)
}

fn start_child(address: &str) -> Result<(), Error> {
    let child = Command::new(std::env::current_exe()?)
        .args(["hang", address])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut ready = child.stdout.ok_or_else(|| Error::other("no output"))?;
    ready.read_exact(&mut [0; READY.len()])
}

fn hang(address: &str) -> Result<(), Error> {
    let _open = TcpStream::connect(address)?;
    let mut stdout = std::io::stdout();
    stdout.write_all(READY)?;
    stdout.flush()?;
    std::thread::sleep(HANG);
    Ok(())
}
