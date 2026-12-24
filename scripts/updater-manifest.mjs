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

// Writes latest.json, the file installed apps ask for updates, from the signed bundles of
// one release:
//
//   node scripts/updater-manifest.mjs <dir> <version> <tag> <notes.md> <pub_date>
//
// Refuses when a bundle is missing or when a signature would be turned away by the apps out
// there: it is checked against the public key they were built with. A release signed with
// any other key would look complete and update nobody.

import { createHash, createPublicKey, verify } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [dir, version, tag, notesFile, pubDate] = process.argv.slice(2);
if (!pubDate) {
	console.error('usage: updater-manifest.mjs <dir> <version> <tag> <notes.md> <pub_date>');
	process.exit(2);
}

// The first bundle of a platform is also the one behind its bare key, for an app that does
// not know how it was installed.
const PLATFORMS = {
	'darwin-aarch64': { app: `stashpad_${version}_aarch64.app.tar.gz` },
	'darwin-x86_64': { app: `stashpad_${version}_x64.app.tar.gz` },
	'linux-aarch64': {
		appimage: `stashpad_${version}_aarch64.AppImage`,
		deb: `stashpad_${version}_arm64.deb`,
		rpm: `stashpad-${version}-1.aarch64.rpm`
	},
	'linux-x86_64': {
		appimage: `stashpad_${version}_amd64.AppImage`,
		deb: `stashpad_${version}_amd64.deb`,
		rpm: `stashpad-${version}-1.x86_64.rpm`
	},
	'windows-aarch64': {
		msi: `stashpad_${version}_arm64_en-US.msi`,
		nsis: `stashpad_${version}_arm64-setup.exe`
	},
	'windows-x86_64': {
		msi: `stashpad_${version}_x64_en-US.msi`,
		nsis: `stashpad_${version}_x64-setup.exe`
	}
};

const base64 = (text) => Buffer.from(text, 'base64');
/** The lines of a minisign file, which Tauri wraps in base64 once more. */
const lines = (text) => base64(text).toString('utf8').split('\n');

const config = JSON.parse(
	readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8')
);
// "Ed", eight bytes of key id, then the key itself.
const pubkey = base64(lines(config.plugins.updater.pubkey)[1]);
const keyId = pubkey.subarray(2, 10);
const key = createPublicKey({
	key: { kty: 'OKP', crv: 'Ed25519', x: pubkey.subarray(10).toString('base64url') },
	format: 'jwk'
});

/** What is wrong with a signature, or null. */
function flaw(file, signature) {
	const [, signed, comment, sealed] = lines(signature);
	const bytes = base64(signed);
	if (bytes.subarray(0, 2).toString() !== 'ED') return 'is in an unknown format';
	if (!bytes.subarray(2, 10).equals(keyId)) return 'was made with another key';
	const own = bytes.subarray(10);
	const hash = createHash('blake2b512').update(readFileSync(file)).digest();
	if (!verify(null, hash, key, own)) return 'does not fit the file';
	const trusted = comment.replace(/^trusted comment: /, '');
	if (!verify(null, Buffer.concat([own, Buffer.from(trusted)]), key, base64(sealed))) {
		return 'has a changed comment';
	}
	if (!trusted.split('\t').includes(`version:${version}`)) return `is not for ${version}`;
	return null;
}

const problems = [];
const platforms = {};
for (const [platform, bundles] of Object.entries(PLATFORMS)) {
	for (const [index, [kind, name]] of Object.entries(bundles).entries()) {
		const file = join(dir, name);
		try {
			const signature = readFileSync(`${file}.sig`, 'utf8').trim();
			const problem = flaw(file, signature);
			if (problem) throw new Error(`its signature ${problem}`);
			const url = `https://github.com/EarMaster/stashpad/releases/download/${tag}/${name}`;
			if (index === 0) platforms[platform] = { signature, url };
			platforms[`${platform}-${kind}`] = { signature, url };
		} catch (e) {
			problems.push(`${name}: ${e.message}`);
		}
	}
}

const notes = readFileSync(notesFile, 'utf8').trim();
if (!notes) problems.push(`${notesFile}: is empty, the update notes would be blank`);

if (problems.length) {
	for (const problem of problems) console.error(`::error::${problem}`);
	process.exit(1);
}

const manifest = { version, notes, pub_date: pubDate, platforms };
writeFileSync(join(dir, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`latest.json: ${version} for ${Object.keys(platforms).length} keys, every signature checked`);
