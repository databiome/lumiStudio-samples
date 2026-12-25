//! ZIP's two encryptions: WinZip's AES (counter mode, HMAC-SHA1, keys by PBKDF2) for reading and writing, and the old
//! ZipCrypto, broken long ago, for reading only.

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha1::Sha1;

enum Cipher {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}

pub struct ZipAes {
    cipher: Cipher,
    hmac: Hmac<Sha1>,
    counter: u128,
    pad: [u8; 128],
    used: usize,
    pub verifier: [u8; 2],
}

pub fn salt_size(strength: u8) -> usize {
    4 + 4 * strength as usize
}

impl ZipAes {
    /// `strength` as ZIP numbers it: 1 = 128, 2 = 192, 3 = 256 bits
    pub fn new(password: &[u8], salt: &[u8], strength: u8) -> Self {
        let size = 8 + 8 * strength as usize;
        let mut keys = vec![0u8; size * 2 + 2];
        pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, 1000, &mut keys);
        let k = GenericArray::from_slice;
        ZipAes {
            cipher: match strength {
                1 => Cipher::A128(aes::Aes128::new(k(&keys[..16]))),
                2 => Cipher::A192(aes::Aes192::new(GenericArray::from_slice(&keys[..24]))),
                _ => Cipher::A256(aes::Aes256::new(GenericArray::from_slice(&keys[..32]))),
            },
            hmac: <Hmac<Sha1> as Mac>::new_from_slice(&keys[size..size * 2]).unwrap(),
            counter: 1,
            pad: [0; 128],
            used: 128,
            verifier: [keys[size * 2], keys[size * 2 + 1]],
        }
    }
    fn apply(&mut self, data: &mut [u8]) {
        let mut at = 0;
        while at < data.len() {
            if self.used == 128 {
                for block in self.pad.chunks_exact_mut(16) {
                    block.copy_from_slice(&self.counter.to_le_bytes());
                    self.counter += 1;
                }
                let mut blocks = [GenericArray::default(); 8];
                for (b, p) in blocks.iter_mut().zip(self.pad.chunks_exact(16)) {
                    b.copy_from_slice(p);
                }
                match &self.cipher {
                    Cipher::A128(c) => c.encrypt_blocks(&mut blocks),
                    Cipher::A192(c) => c.encrypt_blocks(&mut blocks),
                    Cipher::A256(c) => c.encrypt_blocks(&mut blocks),
                }
                for (b, p) in blocks.iter().zip(self.pad.chunks_exact_mut(16)) {
                    p.copy_from_slice(b);
                }
                self.used = 0;
            }
            let n = (128 - self.used).min(data.len() - at);
            for (d, p) in data[at..at + n].iter_mut().zip(&self.pad[self.used..]) {
                *d ^= p;
            }
            self.used += n;
            at += n;
        }
    }
    pub fn encrypt(&mut self, data: &mut [u8]) {
        self.apply(data);
        self.hmac.update(data);
    }
    pub fn decrypt(&mut self, data: &mut [u8]) {
        self.hmac.update(data);
        self.apply(data);
    }
    pub fn code(&self) -> [u8; 10] {
        self.hmac.clone().finalize().into_bytes()[..10].try_into().unwrap()
    }
}

pub struct ZipCrypto([u32; 3]);

fn crc_step(crc: u32, byte: u8) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { c >> 1 ^ 0xEDB88320 } else { c >> 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    TABLE[((crc ^ byte as u32) & 255) as usize] ^ crc >> 8
}

impl ZipCrypto {
    pub fn new(password: &[u8]) -> Self {
        let mut c = ZipCrypto([0x12345678, 0x23456789, 0x34567890]);
        password.iter().for_each(|&b| c.update(b));
        c
    }
    fn update(&mut self, b: u8) {
        let k = &mut self.0;
        k[0] = crc_step(k[0], b);
        k[1] = k[1].wrapping_add(k[0] & 255).wrapping_mul(134775813).wrapping_add(1);
        k[2] = crc_step(k[2], (k[1] >> 24) as u8);
    }
    pub fn decrypt(&mut self, data: &mut [u8]) {
        for b in data {
            let t = (self.0[2] | 2) & 0xFFFF;
            *b ^= (t.wrapping_mul(t ^ 1) >> 8) as u8;
            self.update(*b);
        }
    }
}
