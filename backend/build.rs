use std::{env, fs, io::Read, path::Path};

// Minimal streaming FIPS 180-4 SHA-256 so release/aarch64 builds do not depend
// on an external PATH-resolved sha256sum binary or buffer the entire repo in RAM.
struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (&k, &word) in Self::K.iter().zip(&w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self
            .total_len
            .checked_add(data.len() as u64)
            .expect("hash length overflow");
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                Self::compress(&mut self.state, &self.block);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let chunk: &[u8; 64] = data[..64].try_into().unwrap();
            Self::compress(&mut self.state, chunk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self
            .total_len
            .checked_mul(8)
            .expect("hash bit length overflow");
        self.update(&[0x80]);
        if self.block_len > 56 {
            self.block[self.block_len..].fill(0);
            Self::compress(&mut self.state, &self.block);
            self.block_len = 0;
        }
        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress(&mut self.state, &self.block);
        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write;
            write!(out, "{word:08x}").unwrap();
        }
        out
    }
}

fn collect_sources(root: &Path, directory: &Path, files: &mut Vec<String>) {
    println!("cargo:rerun-if-changed={}", directory.display());
    for entry in fs::read_dir(directory).expect("failed to read source directory") {
        let path = entry.expect("failed to read directory entry").path();
        let meta = fs::symlink_metadata(&path).expect("failed to stat source entry");
        assert!(
            !meta.file_type().is_symlink(),
            "Refusing to hash symlink in plugin sources: {}",
            path.display()
        );
        if meta.is_dir() {
            collect_sources(root, &path, files);
        } else if meta.is_file() {
            files.push(
                path.strip_prefix(root)
                    .expect("source path escaped repository root")
                    .to_str()
                    .expect("source path must be valid UTF-8")
                    .to_owned(),
            );
        }
    }
}

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set");
    let root = Path::new(&manifest_dir)
        .parent()
        .expect("backend manifest must reside under plugin root");
    let mut files = vec![
        "backend/Cargo.toml".to_owned(),
        "backend/Cargo.lock".into(),
        "backend/build.rs".into(),
        "packaging/manifest.template.json".into(),
        "packaging/build-release.py".into(),
        "packaging/launch-backend.py".into(),
    ];
    collect_sources(root, &root.join("backend/src"), &mut files);
    collect_sources(root, &root.join("qml"), &mut files);
    let scripts = root.join("scripts");
    for entry in fs::read_dir(&scripts).expect("failed to read scripts directory") {
        let path = entry.expect("failed to read scripts entry").path();
        let meta = fs::symlink_metadata(&path).expect("failed to stat scripts entry");
        assert!(
            !meta.file_type().is_symlink(),
            "Refusing to hash symlink in scripts: {}",
            path.display()
        );
        if meta.is_file() && path.file_name().is_some_and(|n| n != "audio-rust-backend") {
            files.push(
                path.strip_prefix(root)
                    .expect("script path escaped repository root")
                    .to_str()
                    .expect("script path must be valid UTF-8")
                    .to_owned(),
            );
        }
    }
    println!("cargo:rerun-if-changed={}", scripts.display());
    files.sort();
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 16384];
    for name in files {
        let full = root.join(&name);
        let meta = fs::symlink_metadata(&full).expect("failed to stat tracked source file");
        assert!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "Tracked source must be a regular file: {}",
            full.display()
        );
        println!("cargo:rerun-if-changed={}", full.display());
        let len = meta.len();
        hasher.update(name.as_bytes());
        hasher.update(&[0]);
        hasher.update(len.to_string().as_bytes());
        hasher.update(&[0]);
        let mut file = fs::File::open(&full).expect("failed to open tracked source file");
        let mut read_total = 0u64;
        loop {
            let n = file
                .read(&mut buffer)
                .expect("failed to read tracked source file");
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            read_total += n as u64;
        }
        assert_eq!(
            read_total,
            len,
            "Source file changed while hashing: {}",
            full.display()
        );
    }
    let digest = hasher.finalize_hex();
    assert_eq!(digest.len(), 64);
    println!("cargo:rustc-env=AUDIO_BUILD_ID={digest}");
    println!(
        "cargo:rustc-env=AUDIO_BUILD_TARGET={}",
        env::var("TARGET").expect("TARGET is not set")
    );
}
