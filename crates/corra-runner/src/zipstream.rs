use std::io::{self, Read, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::DeflateEncoder;

const FLAG_DATA_DESC_UTF8: u16 = 0x0808;
const METHOD_DEFLATE: u16 = 8;
const DOS_DATE_1980: u16 = 0x0021;

struct CountingWriter<W> {
    inner: W,
    written: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct Entry {
    name: Vec<u8>,
    crc32: u32,
    compressed: u32,
    uncompressed: u32,
    local_offset: u32,
    external_attr: u32,
}

fn write_u16(w: &mut impl Write, v: u16) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn write_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

pub fn write_dir_zip<W: Write>(root: &Path, out: W) -> io::Result<()> {
    let mut w = CountingWriter {
        inner: out,
        written: 0,
    };
    let mut entries = Vec::new();
    walk_dir(root, "", &mut w, &mut entries)?;

    let cd_offset = u32::try_from(w.written)
        .map_err(|_| io::Error::other("zip archive exceeds 4 GiB limit"))?;
    for e in &entries {
        write_u32(&mut w, 0x0201_4b50)?;
        write_u16(&mut w, 0x0314)?;
        write_u16(&mut w, 20)?;
        write_u16(&mut w, FLAG_DATA_DESC_UTF8)?;
        write_u16(&mut w, METHOD_DEFLATE)?;
        write_u16(&mut w, 0)?;
        write_u16(&mut w, DOS_DATE_1980)?;
        write_u32(&mut w, e.crc32)?;
        write_u32(&mut w, e.compressed)?;
        write_u32(&mut w, e.uncompressed)?;
        write_u16(&mut w, e.name.len() as u16)?;
        write_u16(&mut w, 0)?;
        write_u16(&mut w, 0)?;
        write_u16(&mut w, 0)?;
        write_u16(&mut w, 0)?;
        write_u32(&mut w, e.external_attr)?;
        write_u32(&mut w, e.local_offset)?;
        w.write_all(&e.name)?;
    }
    let cd_size = u32::try_from(w.written - cd_offset as u64)
        .map_err(|_| io::Error::other("zip central directory exceeds 4 GiB limit"))?;
    let count = u16::try_from(entries.len())
        .map_err(|_| io::Error::other("zip archive has too many entries"))?;

    write_u32(&mut w, 0x0605_4b50)?;
    write_u16(&mut w, 0)?;
    write_u16(&mut w, 0)?;
    write_u16(&mut w, count)?;
    write_u16(&mut w, count)?;
    write_u32(&mut w, cd_size)?;
    write_u32(&mut w, cd_offset)?;
    write_u16(&mut w, 0)?;
    w.flush()
}

fn walk_dir<W: Write>(
    dir: &Path,
    prefix: &str,
    w: &mut CountingWriter<W>,
    entries: &mut Vec<Entry>,
) -> io::Result<()> {
    let mut items = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        items.push((name, item.path()));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in items {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_dir() {
            walk_dir(&path, &rel, w, entries)?;
        } else if meta.is_file() {
            write_file_entry(&path, &rel, w, entries)?;
        }
    }
    Ok(())
}

fn write_file_entry<W: Write>(
    path: &Path,
    rel: &str,
    w: &mut CountingWriter<W>,
    entries: &mut Vec<Entry>,
) -> io::Result<()> {
    let name = rel.as_bytes().to_vec();
    if name.len() > u16::MAX as usize {
        return Err(io::Error::other("file path too long for zip entry"));
    }
    let local_offset = u32::try_from(w.written)
        .map_err(|_| io::Error::other("zip archive exceeds 4 GiB limit"))?;

    write_u32(w, 0x0403_4b50)?;
    write_u16(w, 20)?;
    write_u16(w, FLAG_DATA_DESC_UTF8)?;
    write_u16(w, METHOD_DEFLATE)?;
    write_u16(w, 0)?;
    write_u16(w, DOS_DATE_1980)?;
    write_u32(w, 0)?;
    write_u32(w, 0)?;
    write_u32(w, 0)?;
    write_u16(w, name.len() as u16)?;
    write_u16(w, 0)?;
    w.write_all(&name)?;

    let before = w.written;
    let mut enc = DeflateEncoder::new(&mut *w, Compression::default());
    let mut file = std::fs::File::open(path)?;
    let mut hasher = crc32fast::Hasher::new();
    let mut uncompressed: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        enc.write_all(&buf[..n])?;
        uncompressed += n as u64;
    }
    enc.finish()?;

    let compressed = u32::try_from(w.written - before)
        .map_err(|_| io::Error::other("zip entry exceeds 4 GiB limit"))?;
    let uncompressed = u32::try_from(uncompressed)
        .map_err(|_| io::Error::other("zip entry exceeds 4 GiB limit"))?;
    let crc32 = hasher.finalize();

    write_u32(w, 0x0807_4b50)?;
    write_u32(w, crc32)?;
    write_u32(w, compressed)?;
    write_u32(w, uncompressed)?;

    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0o644)
    };
    #[cfg(not(unix))]
    let mode = 0o644u32;

    entries.push(Entry {
        name,
        crc32,
        compressed,
        uncompressed,
        local_offset,
        external_attr: (0o100_000 | mode) << 16,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_valid_zip_skipping_git_and_preserving_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello world\n").unwrap();
        std::fs::write(dir.path().join("sub/b.bin"), [0u8, 1, 2, 255, 42]).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

        let mut zip_bytes = Vec::new();
        write_dir_zip(dir.path(), &mut zip_bytes).unwrap();

        let zip_file = dir.path().join("out.zip");
        std::fs::write(&zip_file, &zip_bytes).unwrap();

        let out = std::process::Command::new("python3")
            .arg("-c")
            .arg(concat!(
                "import sys, zipfile, json\n",
                "with zipfile.ZipFile(sys.argv[1]) as z:\n",
                "    assert z.testzip() is None\n",
                "    print(json.dumps({n: z.read(n).hex() for n in sorted(z.namelist())}))\n",
            ))
            .arg(&zip_file)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "python zipfile validation failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(got["a.txt"].as_str(), Some("68656c6c6f20776f726c640a"));
        assert_eq!(got["sub/b.bin"].as_str(), Some("000102ff2a"));
        assert!(got.get(".git/HEAD").is_none());
    }
}
