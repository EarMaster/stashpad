// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.

//! What every transfer of a whole file has in common: how long it may take, how much of an
//! answer is read, and how a failure is put into words.

use std::time::Duration;

use crate::uierror::UiError;

/// Largest file that can be an attachment. In step with `MAX_ATTACHMENT_BYTES` in
/// `cloud/src/routes/attachments.rs`, which refuses anything larger.
pub const MAX_ATTACHMENT_BYTES: u64 = 256 * 1024 * 1024;

/// Refuse a file the cloud would refuse, before anything is copied or read.
///
/// The one limit there is, for every way a file comes in. There used to be another behind the
/// button of a stash, so the same file was turned down or accepted depending on how it came,
/// and one that was too large was read, encrypted and refused by the server again and again.
pub fn check_attachment_size(name: &str, bytes: u64) -> Result<(), UiError> {
    if bytes <= MAX_ATTACHMENT_BYTES {
        return Ok(());
    }
    let limit = format!("{} MB", MAX_ATTACHMENT_BYTES / 1024 / 1024);
    Err(UiError::with_values(
        "attachment.too_large",
        format!("{} is too large. A file can have up to {}.", name, limit),
        [("name", name.to_string()), ("limit", limit)],
    ))
}

/// How much longer than the file an encrypted one may be.
pub const SEAL_OVERHEAD: u64 = 64 * 1024;

/// The slowest connection a transfer still gets through on, in bytes per second: 1 Mbit/s.
const SLOWEST: u64 = 125_000;

/// How long the transfer of `bytes` may take.
///
/// It was five minutes for every file, so a large one on a slow line broke off each time and
/// began again from the start. The address it goes to is good for an hour.
pub fn transfer_timeout(bytes: u64) -> Duration {
    Duration::from_secs((60 + bytes / SLOWEST).min(60 * 60))
}

/// Read a response to the end, unless it is longer than `limit`.
///
/// Bit by bit: read in one go, an answer that never ends fills the memory first.
pub async fn read_body(mut response: reqwest::Response, limit: u64) -> Result<Vec<u8>, String> {
    let too_long = || format!("the answer is longer than {} bytes", limit);
    let announced = response.content_length().unwrap_or(0);
    if announced > limit {
        return Err(too_long());
    }
    let mut body = Vec::with_capacity(announced as usize);
    while let Some(chunk) = response.chunk().await.map_err(describe)? {
        if (body.len() + chunk.len()) as u64 > limit {
            return Err(too_long());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A failed request in words, without its address. For a file that address is all it takes to
/// fetch it, and the words end up in the log.
pub fn describe(error: reqwest::Error) -> String {
    error.without_url().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_cloud_would_refuse_is_refused_here() {
        assert!(check_attachment_size("a.mp4", MAX_ATTACHMENT_BYTES).is_ok());
        let error = check_attachment_size("a.mp4", MAX_ATTACHMENT_BYTES + 1).unwrap_err();
        assert_eq!(error.code, "attachment.too_large");
        assert_eq!(error.values.unwrap()["limit"], "256 MB");
    }
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Answer one request with these bytes, and return the address to ask at.
    fn serve(answer: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!(
            "http://{}/file?signature=secret",
            listener.local_addr().unwrap()
        );
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            // The other side may hang up before the end, which is the point.
            let _ = stream.write_all(&answer);
        });
        address
    }

    /// Without a length, so the size only shows as it comes in.
    fn unannounced(size: usize) -> Vec<u8> {
        let mut answer = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        answer.resize(answer.len() + size, b'x');
        answer
    }

    #[tokio::test]
    async fn an_answer_is_read_up_to_its_limit_and_no_further() {
        let response = reqwest::get(serve(unannounced(1000))).await.unwrap();
        assert_eq!(read_body(response, 1000).await.unwrap().len(), 1000);

        let response = reqwest::get(serve(unannounced(5_000_000))).await.unwrap();
        assert!(read_body(response, 1000).await.is_err());
    }

    #[tokio::test]
    async fn a_failure_does_not_name_the_address() {
        // Nothing listens here once the listener is gone.
        let free = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let address = format!("http://{}/file?signature=secret", free);
        let error = reqwest::get(address).await.unwrap_err();
        assert!(!describe(error).contains("secret"));
    }

    #[test]
    fn a_large_file_gets_more_time() {
        assert_eq!(transfer_timeout(0).as_secs(), 60);
        assert!(transfer_timeout(MAX_ATTACHMENT_BYTES).as_secs() > 30 * 60);
        assert!(transfer_timeout(u64::MAX).as_secs() <= 60 * 60);
    }
}
