//! Compression: single blocks for the parallel writers, and a reader for each method.

use crate::types::*;
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};

/// A block starts with the 32 KB before it as its dictionary and ends on a byte border, so that the blocks of a file,
/// put together, are one ordinary deflate stream.
pub const BLOCK: usize = 1 << 20;
pub const ZSTD_BLOCK: usize = 4 << 20;
pub const WINDOW: usize = 32768;

pub fn deflate_level(level: u32) -> u32 {
    level.clamp(1, 9)
}
/// 1..9 as the user sees it to zstd's 1..19
pub fn zstd_level(level: u32) -> i32 {
    [1, 1, 2, 3, 3, 5, 9, 12, 15, 19][level.min(9) as usize]
}

pub fn deflate_block(input: &[u8], dictionary: &[u8], last: bool, level: u32) -> Result<Vec<u8>> {
    let mut c = Compress::new(Compression::new(deflate_level(level)), false);
    if !dictionary.is_empty() {
        c.set_dictionary(dictionary).map_err(|e| Error::Problem(e.to_string()))?;
    }
    let mut out = Vec::with_capacity(input.len() + input.len() / 512 + 256);
    let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let at = c.total_in() as usize;
        let status = c.compress_vec(&input[at..], &mut out, flush).map_err(|e| Error::Problem(e.to_string()))?;
        let all = c.total_in() as usize == input.len();
        if status == Status::StreamEnd || (!last && all && out.len() < out.capacity()) {
            return Ok(out);
        }
        out.reserve(64 * 1024);
    }
}

pub fn zstd_block(input: &[u8], level: u32) -> Result<Vec<u8>> {
    let mut c = zstd::bulk::Compressor::new(zstd_level(level))?;
    Ok(c.compress(input)?)
}

/// Work done on every core, results taken in order. `make` gives the next piece, `take` gets each result.
pub fn ordered<T: Send, R: Send>(
    threads: usize,
    mut make: impl FnMut() -> Result<Option<T>>,
    work: impl Fn(T) -> R + Sync,
    mut take: impl FnMut(R) -> Result<()>,
) -> Result<()> {
    let ahead = threads * 2 + 2;
    let (send, receive) = crossbeam_channel::bounded::<(T, crossbeam_channel::Sender<R>)>(ahead);
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            let receive = receive.clone();
            let work = &work;
            s.spawn(move || {
                for (piece, answer) in receive {
                    let _ = answer.send(work(piece));
                }
            });
        }
        drop(receive);
        let send = send; // dropped when this closure ends, however it ends: the workers stop then
        let mut waiting: VecDeque<crossbeam_channel::Receiver<R>> = VecDeque::new();
        let lost = || Error::Problem("작업 스레드가 멈췄습니다.".into());
        loop {
            let piece = make()?;
            let ended = piece.is_none();
            if let Some(p) = piece {
                let (answer, wait) = crossbeam_channel::bounded(1);
                send.send((p, answer)).map_err(|_| lost())?;
                waiting.push_back(wait);
            }
            while waiting.len() >= if ended { 1 } else { ahead } {
                take(waiting.pop_front().unwrap().recv().map_err(|_| lost())?)?;
            }
            if ended {
                return Ok(());
            }
        }
    })
}

/// Reads until the buffer is full or the source ends.
pub fn fill(from: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match from.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// One stream packed on every core: gzip becomes one ordinary member, Zstandard several frames in a row.
pub fn pack_stream(from: &mut (dyn Read + Send), to: &mut dyn Write, zstd: bool, level: u32, threads: usize) -> Result<()> {
    let block = if zstd { ZSTD_BLOCK } else { BLOCK };
    if !zstd {
        write_out(to, &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255])?;
    }
    let mut before: Vec<u8> = vec![];
    let mut next = {
        let mut b = vec![0; block];
        let n = fill(from, &mut b)?;
        b.truncate(n);
        Some(b)
    };
    let mut crc = crc32fast::Hasher::new();
    let mut total = 0u64;
    ordered(
        threads,
        || {
            let Some(data) = next.take() else { return Ok(None) };
            if data.len() == block {
                let mut b = vec![0; block];
                let n = fill(from, &mut b)?;
                b.truncate(n);
                if n > 0 {
                    next = Some(b);
                }
            }
            let dictionary = std::mem::replace(&mut before, data[data.len().saturating_sub(WINDOW)..].to_vec());
            Ok(Some((data, dictionary, next.is_none())))
        },
        |(data, dictionary, last)| {
            let mut h = crc32fast::Hasher::new();
            h.update(&data);
            let packed = if zstd { zstd_block(&data, level) } else { deflate_block(&data, &dictionary, last, level) };
            packed.map(|p| (p, h, data.len()))
        },
        |done| {
            let (packed, h, n) = done?;
            crc.combine(&h);
            total += n as u64;
            write_out(to, &packed)
        },
    )?;
    if !zstd {
        write_out(to, &crc.finalize().to_le_bytes())?;
        write_out(to, &(total as u32).to_le_bytes())?;
    }
    Ok(())
}

/// Raw deflate. flate2's own reader takes a stream that ends too early for its end; this one tells.
pub struct Inflate<R: BufRead> {
    from: R,
    state: Decompress,
    done: bool,
}
impl<R: BufRead> Inflate<R> {
    pub fn new(from: R) -> Self {
        Inflate { from, state: Decompress::new(false), done: false }
    }
    pub fn into_inner(self) -> R {
        self.from
    }
}
impl<R: BufRead> Read for Inflate<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while !self.done {
            let input = self.from.fill_buf()?;
            let ended = input.is_empty();
            let (i, o) = (self.state.total_in(), self.state.total_out());
            let status = self.state.decompress(input, buf, FlushDecompress::None).map_err(|_| io::Error::other(damaged()))?;
            let (i, o) = ((self.state.total_in() - i) as usize, (self.state.total_out() - o) as usize);
            self.from.consume(i);
            self.done = status == Status::StreamEnd;
            if o > 0 {
                return Ok(o);
            }
            if ended && !self.done {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(0)
    }
}

pub fn method_name(method: u16) -> String {
    match method {
        0 => "Store".into(),
        8 => "Deflate".into(),
        9 => "Deflate64".into(),
        12 => "BZip2".into(),
        14 => "LZMA".into(),
        93 | 20 => "Zstandard".into(),
        95 => "XZ".into(),
        98 => "PPMd".into(),
        99 => "AES".into(),
        n => format!("방식 {n}"),
    }
}

/// The reader for a ZIP method.
pub fn unpack<'a>(method: u16, from: impl Read + 'a, size: u64) -> Result<Box<dyn Read + 'a>> {
    let mut from = BufReader::with_capacity(256 * 1024, from);
    Ok(match method {
        0 => Box::new(from),
        8 => Box::new(Inflate::new(from)),
        9 => Box::new(deflate64::Deflate64Decoder::with_buffer(from)),
        12 => Box::new(bzip2::bufread::MultiBzDecoder::new(from)),
        14 => {
            let mut head = [0u8; 9];
            from.read_exact(&mut head)?;
            if u16::from_le_bytes([head[2], head[3]]) != 5 {
                return Err(damaged());
            }
            let mut filters = liblzma::stream::Filters::new();
            filters.lzma1_properties(&head[4..9]).map_err(|_| damaged())?;
            let stream = liblzma::stream::Stream::new_raw_decoder(&filters).map_err(|_| damaged())?;
            // without an end mark the stream just stops: the size says where
            Box::new(liblzma::bufread::XzDecoder::new_stream(from, stream).take(size))
        }
        93 | 20 => Box::new(zstd::stream::read::Decoder::with_buffer(from)?),
        95 => Box::new(liblzma::bufread::XzDecoder::new_multi_decoder(from)),
        n => return problem(format!("지원하지 않는 압축 방식입니다: {}", method_name(n))),
    })
}

/// What is around a tar or a single file.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wrap {
    None,
    Gzip,
    Xz,
    Zstd,
    Bzip2,
    Lzma,
}

impl Wrap {
    pub fn of(head: &[u8]) -> Wrap {
        match head {
            [0x1f, 0x8b, ..] => Wrap::Gzip,
            [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Wrap::Xz,
            [0x28, 0xb5, 0x2f, 0xfd, ..] => Wrap::Zstd,
            [b'B', b'Z', b'h', b'1'..=b'9', 0x31 | 0x17, ..] => Wrap::Bzip2,
            [0x5d, 0, 0, _, _, ..] if head.len() > 13 => Wrap::Lzma,
            _ => Wrap::None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Wrap::None => "",
            Wrap::Gzip => "GZ",
            Wrap::Xz => "XZ",
            Wrap::Zstd => "ZST",
            Wrap::Bzip2 => "BZ2",
            Wrap::Lzma => "LZMA",
        }
    }
    pub fn read<'a>(self, from: impl Read + 'a) -> Result<Box<dyn Read + 'a>> {
        let from = BufReader::with_capacity(256 * 1024, from);
        Ok(match self {
            Wrap::None => Box::new(from),
            Wrap::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(from)),
            Wrap::Xz => Box::new(liblzma::bufread::XzDecoder::new_multi_decoder(from)),
            Wrap::Zstd => Box::new(zstd::stream::read::Decoder::with_buffer(from)?),
            Wrap::Bzip2 => Box::new(bzip2::bufread::MultiBzDecoder::new(from)),
            Wrap::Lzma => {
                let s = liblzma::stream::Stream::new_lzma_decoder(u64::MAX).map_err(|_| damaged())?;
                Box::new(liblzma::bufread::XzDecoder::new_stream(from, s))
            }
        })
    }
}
