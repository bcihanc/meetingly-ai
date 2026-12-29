//! The file of a sound: the header of a WAV file, reading one, and the tools of macOS that make a small file of it and
//! back. Nothing here knows of meetings (recordings.rs).

use crate::disk;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub const HEADER: u64 = 44;
/// A sample of both sides.
pub const SAMPLE: u64 = 4;
pub const SAMPLES: u64 = 16_000;
pub const SECOND_BYTES: u64 = SAMPLES * SAMPLE;
/// The header of a WAV file counts to 4 GB, which is 18.6 hours. The sound ends before that.
pub const LONGEST: u64 = 18 * 3600 * SECOND_BYTES;
/// How far the length of the packed sound may be off, in seconds.
const TOLERANCE: f64 = 0.1;
/// An hour of sound takes 5 s, so whatever takes this long hangs.
const TOOL_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The file that can take the place of `wav`: complete, of the right length and on the disk.
pub async fn half_packed(wav: &Path, half: &Path, length: f64) -> Result<(), String> {
    convert(&["-f", "m4af", "-d", "aac", "-b", "48000"], wav, half).await?;
    checked(half, length).await?;
    File::open(half).and_then(|file| disk::sync(&file)).map_err(|e| e.to_string())
}

/// Runs a sound tool of macOS, and gives what it prints.
async fn tool(name: &str, args: &[&str], files: &[&Path]) -> Result<String, String> {
    let mut command = tokio::process::Command::new(Path::new("/usr/bin").join(name));
    command.args(args).args(files).stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(TOOL_LIMIT, command.output()).await.map_err(|_| format!("{name} hangs"))?.map_err(|e| format!("{name}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{name} failed: {}", String::from_utf8_lossy(&output.stderr).lines().next().unwrap_or_default()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub async fn convert(how: &[&str], from: &Path, to: &Path) -> Result<(), String> {
    tool("afconvert", how, &[from, to]).await?;
    // It makes a new file with the usual rights. Nobody else could open the folder meanwhile.
    #[cfg(unix)]
    fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn seconds(file: &Path) -> Result<f64, String> {
    let info = tool("afinfo", &["-x"], &[file]).await?;
    let length = info.split_once("<duration units=\"sec\">").and_then(|(_, rest)| rest.split('<').next()?.parse().ok());
    length.ok_or_else(|| "afinfo gives no length".into())
}

pub async fn checked(file: &Path, length: f64) -> Result<(), String> {
    let got = seconds(file).await?;
    if (got - length).abs() <= TOLERANCE { Ok(()) } else { Err(format!("{length:.1} s of sound became {got:.1} s")) }
}

pub async fn read_right_side(file: PathBuf) -> Result<Vec<f32>, String> {
    tokio::task::spawn_blocking(move || right_side(&file)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// The right side of a WAV file with two sides of 16 bit. macOS puts more into the header than we do.
pub fn right_side(file: &Path) -> std::io::Result<Vec<f32>> {
    let mut file = BufReader::new(File::open(file)?);
    file.seek(SeekFrom::Start(12))?;
    let mut left = loop {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        if &chunk[..4] == b"data" {
            break size as usize;
        }
        file.seek_relative(i64::from(size) + i64::from(size % 2))?;
    };
    let mut samples = Vec::with_capacity(left / SAMPLE as usize);
    let mut block = vec![0; SECOND_BYTES as usize];
    while left > 0 {
        let size = left.min(block.len());
        file.read_exact(&mut block[..size])?;
        samples.extend(block[..size].chunks_exact(SAMPLE as usize).map(|s| f32::from(i16::from_le_bytes([s[2], s[3]])) / 32_768.0));
        left -= size;
    }
    Ok(samples)
}

/// The header of a WAV file with so many bytes of sound.
pub fn header(bytes: u32) -> Vec<u8> {
    let mut header = b"RIFF".to_vec();
    header.extend((bytes + HEADER as u32 - 8).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16u32.to_le_bytes());
    header.extend([1u16, 2].into_iter().flat_map(u16::to_le_bytes)); // PCM, both sides
    header.extend([SAMPLES as u32, SECOND_BYTES as u32].into_iter().flat_map(u32::to_le_bytes));
    header.extend([SAMPLE as u16, 16].into_iter().flat_map(u16::to_le_bytes));
    header.extend(b"data");
    header.extend(bytes.to_le_bytes());
    header
}

/// Puts the true length into the header, also after a kill, and cuts off half a sample. Gives the number of samples.
pub fn complete(mut file: &File) -> std::io::Result<u64> {
    let samples = file.metadata()?.len().saturating_sub(HEADER).min(LONGEST) / SAMPLE;
    file.set_len(HEADER + samples * SAMPLE)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header((samples * SAMPLE) as u32))?;
    disk::sync(file)?;
    Ok(samples)
}
