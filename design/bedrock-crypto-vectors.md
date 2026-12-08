# Bedrock session crypto: legacy CTR + trailer known-answer vectors

**Status: transcription of a first-party *legacy* scheme, unverified against the pin.**

> These vectors pin one written description of a Bedrock packet-stream cipher
> (AES-256-CTR with a per-packet SHA-256 trailer) to absolute byte values so an
> implementation can be tested against something other than itself.
>
> They are **not** evidence about what BDS **1.26.66.1 / protocol 2225** does on
> the wire. Nothing here has been checked against that build, a stock client, or
> a capture. Do not cite this file as current Bedrock wire behavior, and do not
> gate a compatibility claim on it. See section 9 for what would settle the question
> and section 10 for what is deliberately out of scope.

## 1. Provenance

The scheme transcribed here comes from Sera's own first-party code, which she
released for reuse in Lithicraft.

| What | Where | Method / member |
|---|---|---|
| Cipher | `/Users/daeken/projects/Amethyx/BedrockProtocol/Crypto.cs` | `BedrockCipher`: `CreatePair`, `InitIv`, `XorKeystream`, `EncryptPacket`, `DecryptPacket`, `ComputeTrailer` |
| Tests | `/Users/daeken/projects/Amethyx/Tests/CryptoSeamTests.cs` | `CryptoSeamTests.BedrockCipher_RoundTripsAndValidatesTrailer`, `CryptoSeamTests.BedrockCipher_TamperedTrailerRejected`, `CrossImplCryptoTests.BedrockCipher_CrossImpl_ScEncrypts_BclDecrypts` |

The file's own header comment makes the version claim transcribed in section 2:
"AES-256-CTR with IV = SecretKey[:12] || 0x00000002" for "protocol >=428", with an
8-byte appended trailer and a cipher that is "stateful across the connection --
feed it bytes in send-order / receive-order respectively, no per-packet IV reset."

The range it names is `>=428`: a scheme that arrived at protocol 428 and is
described without an upper bound. That comment is the only version claim available
to this lane. It is a comment, not a capture.

**Why this file exists:** the first-party tests are round trips. A key is drawn
from `RandomNumberGenerator.GetBytes`, packets are encrypted and decrypted by two
instances of the same class, and only packet lengths are asserted. A cipher that
agreed with itself but not with Bedrock would pass all of them -- including the
tampered-trailer test, which only proves some 8-byte trailer is checked. There is
no fixed-key, fixed-plaintext vector anywhere in that test file. These are the
absolute values it lacks.

This note contains no third-party source, game binaries, captures, or assets, and
no identity or credential material. The session key in section 4 is a synthetic
constant derived from a literal label, not a secret.

## 2. Scheme as transcribed

Byte-exact restatement of what the code above does, so the vectors can be
re-derived without reading it:

```
key          = 32-byte shared secret (input; how it is negotiated is out of scope)
E(k, b)      = AES-256 block encryption of 16-byte block b under key k
ctr_block(i) = key[0..12] || be32(2 + i)        for i = 0, 1, 2, ...
keystream    = E(key, ctr_block(0)) || E(key, ctr_block(1)) || ...

per direction: one stateful keystream position `pos` (starts 0, never resets)
per direction: one packet counter `n` (starts 0, +1 per packet, independent of pos)

encrypt(plaintext P):
    trailer = SHA-256( le64(n) || P || key )[0..8]
    body    = P || trailer                      # trailer is INSIDE the ciphertext
    C       = body XOR keystream[pos .. pos+len(body)]
    pos    += len(body); n += 1
    output C                                    # length = len(P) + 8

decrypt(C, validate):
    require len(C) >= 8
    body = C XOR keystream[pos .. pos+len(C)]
    pos += len(C)
    if validate: require body[-8..] == SHA-256( le64(n) || body[0..-8] || key )[0..8]
    n += 1
    return body[0..-8]                          # validate defaults to false
```

Consequences worth stating explicitly, because they drive the vectors:

- The trailer is computed over the **plaintext** and then encrypted with it. The
  8 trailer bytes consume 8 bytes of keystream like any other byte.
- Stream advance per packet is `len(P) + 8`, not `len(P)`. Consecutive packets are
  therefore almost always non-block-aligned relative to each other, and a packet
  usually straddles a block boundary.
- `pos` and `n` are separate counters. `pos` advances by `len(P)+8` per packet;
  the block index advances by `ceil((len(P)+8)/16)` with the partial block carried.
  Any divergence between the two is exactly what a skipped packet looks like.
- Each direction gets a fresh instance, so both counters restart at 0 for the other
  direction. They are not shared and not cross-checked.
- The trailer is not authentication in any modern sense: a truncated (64-bit)
  SHA-256 with the key appended to the hash input -- a keyed hash, not HMAC, not an
  AEAD tag. It is also **off by default** in the first-party code (matching the
  `cloudburst.validateEncryption=false` default that code cites). Treat it as an
  accident/dedup check, never as authentication.

Implementation detail of the first-party code, not of the wire: it writes
`be32(2 + block_index)` into bytes 12..15 after truncation to 32 bits, so the
counter wraps inside the last four bytes instead of carrying into `key[11]` after
about 2^32 blocks (64 GiB per direction). A true 128-bit CTR would carry. The two
agree for any traffic this project will produce, and no vector below exercises the
wrap.

## 3. How these vectors were derived

Deliberately not by running the first-party implementation. Two independent routes,
both standard tooling, cross-checked against each other:

1. **Keystream, route A** -- OpenSSL CTR mode over a zero buffer:
   `openssl enc -aes-256-ctr -K <key> -iv <key[:12]||00000002> -nosalt` on N zero
   bytes yields N bytes of keystream (OpenSSL 4.1.0).
2. **Keystream, route B** -- per-block ECB of the explicit IVs:
   `openssl enc -aes-256-ecb -nopad -K <key> -nosalt` over `key[:12]||be32(2+i)`
   for `i = 0..7`, concatenated. Routes A and B agree bit for bit on all 114 bytes
   used here.
3. **Trailer** -- `hashlib.sha256(le64(n) + P + key)[:8]` from the Python standard
   library, written from the section 2 description rather than from the C#.

Route A only equals the scheme because OpenSSL's CTR is a full 128-bit big-endian
counter, which coincides with "low 32 bits fixed at `2+i`" while `2+i < 2^32`. That
convention was confirmed against the published NIST SP 800-38A F.5.5 AES-256-CTR
vector (start counter `f0f1...feff`, first plaintext block `6bc1bee2...172a` ->
`601ec313775789a5b7a7f504bbf3d228`), used only to validate the tool, not as a
Lithicraft fixture.

Residual risk after this cross-check: both routes use OpenSSL's AES core, so the
vectors prove the mode/counter/offset construction, not AES-256 itself (which is not
in question). The trailer values are a transcription test of section 2, nothing more.

Reproduce any row without Python:

```sh
# keystream (route A), 114 bytes
openssl enc -aes-256-ctr -K 4d8bef541fcb1fcc56af814837ddf621458a25e3a2befe887a9b79a628006d6b \
  -iv 4d8bef541fcb1fcc56af814800000002 -nosalt < /dev/zero | head -c 114 | xxd -p -c 114
# one packet's trailer: SHA-256(LE64(n) || plaintext || key), first 8 bytes
# (bash printf; both commands verified with OpenSSL 4.1.0)
{ printf '\x00\x00\x00\x00\x00\x00\x00\x00'; printf 'Lithicraft-M1'; \
  printf '\x4d\x8b\xef\x54\x1f\xcb\x1f\xcc\x56\xaf\x81\x48\x37\xdd\xf6\x21\x45\x8a\x25\xe3\xa2\xbe\xfe\x88\x7a\x9b\x79\xa6\x28\x00\x6d\x6b'; } \
  | openssl dgst -sha256
# expect 95a78affd2c768a3...  (the route-A output above must equal the concatenation
# of the section 4 table; `head` closing the pipe is why openssl reports a write error)
```

## 4. Key and keystream

Session key (synthetic: `SHA-256("lithicraft/bedrock-crypto-vectors/v1 session key")`):

```
4d8bef541fcb1fcc56af814837ddf621458a25e3a2befe887a9b79a628006d6b
```

The keystream is fully determined by 8 AES block encryptions, so anyone can check a
single block with one AES-256 encryption. That makes this the most portable part of
the file:

| block | IV = `key[:12] || be32(2+i)` | keystream block |
|---|---|---|
| 0 | `4d8bef541fcb1fcc56af814800000002` | `0c6c083dffc2998044cdbd80dca2563f` |
| 1 | `4d8bef541fcb1fcc56af814800000003` | `fd484b1e8de439dcddc001015537be7e` |
| 2 | `4d8bef541fcb1fcc56af814800000004` | `f8daf1607d609c681a552bf63f17a8ae` |
| 3 | `4d8bef541fcb1fcc56af814800000005` | `14977453936da763096919ce14f34d9d` |
| 4 | `4d8bef541fcb1fcc56af814800000006` | `383b43eb3f15fa3eaab14d1fb14390da` |
| 5 | `4d8bef541fcb1fcc56af814800000007` | `4609a75d4fe6db049b6b76d5d3ebb816` |
| 6 | `4d8bef541fcb1fcc56af814800000008` | `751bc858c1473ae79a42bc0ca59468e5` |
| 7 | `4d8bef541fcb1fcc56af814800000009` | `2dc4e39a44bb4a4110d823e8c5404eb1` |

## 5. Consecutive packets in one direction (session S1)

Six packets encrypted in order on one cipher instance. Counter `n` and stream
position `pos` are listed so an implementation can assert both, not just the bytes.
`trailer` is the 8 plaintext bytes before encryption.

| # | n | P len | plaintext P | trailer (pre-enc) | pos in -> out | blocks | ciphertext C |
|---|---|---|---|---|---|---|---|
| 0 | 0 | 13 | `4c6974686963726166742d4d31` (`Lithicraft-M1`) | `95a78affd2c768a3` | 0 -> 21 | 0 -> 1 | `40057c5596a1ebe122b990cded37f1b5029a8c762e` |
| 1 | 1 | 1 | `61` (`a`) | `4894e54454d68b71` | 21 -> 30 | 1 (off 5) -> 1 | `857148388455d7de46` |
| 2 | 2 | 5 | `0001020304` | `f492ff5f03509ae0` | 30 -> 43 | 1 (off 14) -> 2 | `be7ffad9f594ef9fc36b4acfcb` |
| 3 | 3 | 16 | `626c6f636b2d616c69676e65642d3136` (`block-aligned-16`) | `17eb5b439e7af7ff` | 43 -> 67 | 2 (off 11) -> 4 | `945378cbc539f6183af403c20724582fd9ffa80e0342ccbc` |
| 4 | 4 | 31 | `6e6f6e626c6f636b2d7374726164646c65732d6163726f73732d33312d6279` (`nonblock-straddles-across-31-by`) | `ee6f1ec61207bd3f` | 67 -> 106 | 4 (off 3) -> 6 | `85507b9852c5d22632c237e2bb226dcb383ccbba67e90405a6fed8893b17622637df8128e0277d` |
| 5 | 5 | 0 | (empty) | `84b387251289e08a` | 106 -> 114 | 6 (off 10) -> 7 | `38bf22b17a6ccd4e` |

Total stream consumed: 114 bytes, 7 full blocks plus 2 bytes of block 7.

What each row is there to catch:

- **#0** -- offset 0, aligned start; catches a wrong IV, a wrong key length, and a
  trailer appended after rather than before encryption.
- **#1** -- starts 5 bytes into block 1. Catches a per-packet keystream reset and any
  implementation that rounds the stream position up to a block boundary.
- **#2** -- starts 14 bytes into block 1, so it uses 2 bytes of block 1 then 11 of
  block 2: the mid-packet block carry.
- **#3** -- a 16-byte plaintext, i.e. an exactly-one-block body before the trailer is
  added, so the resulting 24-byte packet spans 3 blocks. Catches "trailer length left
  out of the advance", which would land at 59 rather than 67.
- **#4** -- 31-byte plaintext at offset 3: the widest straddle in the set.
- **#5** -- empty plaintext, so the 8-byte output is entirely encrypted trailer. This
  is an edge case of the transcribed scheme, not a claim that Bedrock ever sends an
  empty payload; treat it as a defensive-input test, not wire knowledge.

## 6. Statefulness: same plaintext, fresh session

Session S2 uses the same key, a new cipher instance, and packet #2's plaintext as its
first packet:

| n | plaintext | trailer | ciphertext |
|---|---|---|---|
| 0 | `0001020304` | `7debb9c17e7ef1a4` | `0c6d0a3efbbf723985b3c37178` |

Compare with section 5 #2 (`be7ffad9f594ef9fc36b4acfcb`). Same bytes, different
trailer and different ciphertext: the first because `n` restarted, the second
because `pos` restarted. An implementation that resets a per-packet IV, or reuses
`n` across directions, fails here while still round-tripping happily.

## 7. Counter vectors

The trailer counter and the CTR block counter are independent. These values separate
them:

| Value | Bytes |
|---|---|
| `SHA-256(le64(2) + 0001020304 + key)[0..8]` | `f492ff5f03509ae0` (correct, n=2) |
| `SHA-256(le64(1) + 0001020304 + key)[0..8]` | `49288cd87a2f55b9` (what a decryptor that skipped one packet computes) |
| `SHA-256(le64(0) + 0001020304 + key)[0..8]` | `7debb9c17e7ef1a4` (fresh-session value, section 6) |

So one lost or reordered packet breaks the trailer counter **and** desynchronises the
keystream by `len+8` bytes. The scheme has no resynchronisation mechanism; the only
recovery a first-party-shaped implementation has is to drop the connection. A decoder
must fail loudly rather than guess its way back into phase.

Block-counter assertion for section 5: after packet k, `pos` equals
`sum(len(P_i)+8 for i<=k)` and the next byte comes from block `pos // 16` at offset
`pos % 16`. The six packets start at positions `21, 30, 43, 67, 106` -> blocks
`1, 1, 2, 4, 6` (offsets `5, 14, 11, 3, 10`), and the stream ends at `114` -> block
`7`, offset 2. Both the positions and the block arithmetic must match.

## 8. Corrupt packets

All cases start from section 5 #1 (n=1, `P = 61`, C = `857148388455d7de46`)
decrypted in phase at `pos = 21`.

| ID | Mutation | Result |
|---|---|---|
| C1 | C = `857148388455d7de47` (last byte, the encrypted trailer) | body decrypts to `61 4894e54454d68b70`; payload survives, transmitted trailer `...8b70` != expected `...8b71`, so `validate` must fail. With `validate:false` it silently returns `61`. |
| C2 | C = `847148388455d7de46` (first byte, the payload) | body decrypts to `604894e54454d68b71`; plaintext became `60`, and the recomputed trailer `2fefe51b2af0bea2` != transmitted `4894e54454d68b71`, so `validate` must fail. |
| C3 | C truncated to 7 bytes | must raise "shorter than trailer" before touching the keystream; `pos` unchanged. |
| C4 | section 5 #0 followed by #2 (packet #1 lost) | #2 decrypts at `pos = 21` instead of 30 and with `n = 1` instead of 2: garbage plaintext **and** trailer mismatch (section 7). |
| C5 | section 5 #1 delivered twice | the second delivery decrypts at `pos = 30` with `n = 2`, producing garbage that happens to be a 9-byte body; trailer mismatch. Length is unaffected, so only the trailer detects it. |

Reading of C1/C2: the trailer catches payload corruption and trailer corruption in
validation mode, but it cannot tell you which 8 bytes were the trailer -- the split is
positional, by length. Any length error (C5, or a frame-boundary bug in the transport)
moves the split and therefore corrupts both halves at once. C4 shows the scheme has no
ordering protection beyond the counter inside the hash.

## 9. What would have to be true for this to be wire evidence

None of the following has been done. Each is a falsifier for this note, not a
formality:

1. Capture one encrypted session between a **stock client** and the pinned
   **BDS 1.26.66.1** (protocol 2225) on the M1 isolated LAN, and recover the
   negotiated secret the way the client does.
2. Compare the first post-handshake encrypted packet against section 5-shaped output:
   same key, `pos = 0`, `n = 0`, one packet.
3. A single byte of disagreement falsifies the transcription **for 2225**; this file
   then becomes historical, the scheme belongs to an older protocol range, and it
   must not be cited for the pin.

This lane produced no evidence either way. There is no pinned BDS build on this
machine -- only a Windows x64 `1.21.11401.0` APPX archive, which is not the pin and
was not analysed. Do not read the absence of contrary evidence as confirmation:
proprietary clients ship general-purpose crypto libraries for unrelated reasons, and
string-level inspection of a stripped binary could not settle this even if attempted.

Until step 2 succeeds, everything here is a **regression harness for a legacy
description**. A passing test proves only "our implementation agrees with our
transcription".

## 10. Deliberately out of scope

- **Auth and handshake.** The first-party file sits next to P-384 ECDH, ES384 JWTs and
  `x5u` certificate chains. None of that is transcribed, derived, or implemented here,
  and these vectors say nothing about how the session key is reached. No key
  negotiation, certificate, or identity material appears in this file, and the vectors
  must not be reused as an auth fixture.
- **Credentials, identity, real traffic.** No captures, no player data, no server
  endpoints. The key is a synthetic constant from a literal label.
- **Batch and framing layout.** Whether the transport length prefix or compression sits
  inside or outside the encrypted region is a transport-lane question. Section 5
  defines "packet" only as "whatever plaintext was handed to `EncryptPacket`".
- **Protocols below 428.** The CRC32-era trailer is not modelled.
- **Any claim about current Bedrock.** See section 9.