# bitcoin2050-block-files

[![tests](https://github.com/bitcoin-2050/block-files/actions/workflows/tests.yml/badge.svg?branch=main)](https://github.com/bitcoin-2050/block-files/actions/workflows/tests.yml) [![crates.io](https://img.shields.io/crates/v/bitcoin2050-block-files)](https://crates.io/crates/bitcoin2050-block-files) [![docs.rs](https://img.shields.io/docsrs/bitcoin2050-block-files)](https://docs.rs/bitcoin2050-block-files) [![license](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/bitcoin-2050/block-files/blob/main/LICENSE)

![bitcoin2050-block-files opens the files of a Bitcoin node, blk00000.dat and the next ones, and gives the blocks, first to last.](https://bitcoin2050.org/pictures/block-files/cover.svg)

A Bitcoin node keeps the whole chain on your disk, in files named `blk00000.dat`, `blk00001.dat` and so on. This crate opens those files and gives you the blocks, first to last.

```sh
cargo add bitcoin2050-block-files
```

It needs the files of a node, which can be running or stopped: they are only read. Paste this in `src/main.rs`, put [your folder](#where-the-files-are) in it, then `cargo run --release`:

```rust,no_run
use std::path::Path;

use bitcoin2050_block_files::{NetworkMagic, NodeChain};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = Path::new("/home/me/.bitcoin/blocks");
    let chain = NodeChain::open(folder, NetworkMagic::MAINNET)?;

    let mut reader = chain.reader();
    for (height, block) in chain.blocks() {
        let bytes = reader.read_block(block)?.bytes;
        println!("{height} {} {} bytes", block.block_hash, bytes.len());
    }
    Ok(())
}
```

It starts so, and goes on to the last block:

```text
0 000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f 285 bytes
1 00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048 215 bytes
```

No node at hand? The [repository](https://github.com/bitcoin-2050/block-files) has the files of a small test chain: give the folder `tests/data/node`, with `NetworkMagic::REGTEST`.

You cannot just read these files: the blocks are in the order they arrived, not in the order of the chain, and nodes installed since version 28.0 mask every byte, unless told not to. Use this crate when you want to go through the whole chain, to index it, count something or check a theory, without asking the node for each block. A block that the node is writing at that moment is waited for.

| You want to | Look at |
| --- | --- |
| know which folder to give | [where the files are](#where-the-files-are) |
| take one block out | [by its hash or its height](#take-one-block-out) |
| find the block of a transaction | [a transaction](#find-a-transaction) |
| know the date and the fees of every block | [the coins that a block spent](#read-the-coins-that-a-block-spent) |
| read a node that prunes, or that still downloads | [the pieces of the chain](#when-the-chain-is-not-whole) |
| save what a damaged disk still has | [a damaged file](#when-a-file-is-damaged) |
| see the blocks that lost their place | [the other branches](#see-the-blocks-that-lost) |
| keep pages of your own in such files | [a register](#a-register-of-your-own) |
| compare it with the other crates | [its speed](#speed) |

**Want a whole program?** The [cookbook](https://bitcoin2050.org/cookbook/block-files/) has whole programs made with this crate, to run as they are and to take in your project: [recipes](#recipes).

## Speed

| | **This crate** | Other | |
| --- | ---: | ---: | ---: |
| Decode 99 blocks of 1 MB in chain order | **38 ms** | 288 ms, `blocks_iterator` | 7.6× faster |
| List 20,000 blocks in chain order | **5.1 ms** | 38.9 ms, `bitcoin-block-parser` | 7.6× faster |

This crate works on one thread, the two others on several. The files are in the memory of the system. On a 64-bit ARM processor, `bitcoin-block-parser` 0.5.3, `blocks_iterator` 3.0.0. Measure it again: `cargo bench`. Built with `lto = "fat"` and `codegen-units = 1`: put both in the `[profile.release]` of your program to get these times.

<!-- x86-64 -->
The same on an x86-64 processor:

| | **This crate** | Other | |
| --- | ---: | ---: | ---: |
| Decode 99 blocks of 1 MB in chain order | **96.8 ms** | 768 ms, `blocks_iterator` | 7.9× faster |
| List 20,000 blocks in chain order | **11 ms** | 26.2 ms, `bitcoin-block-parser` | 2.4× faster |

<!-- end of x86-64 -->

## Where the files are

Give the folder `blocks`, inside the data folder of the node:

| System | Main network |
| --- | --- |
| Linux | `~/.bitcoin/blocks` |
| macOS | `~/Library/Application Support/Bitcoin/blocks` |
| Windows | `%LOCALAPPDATA%\Bitcoin\blocks` |

The other networks have a folder of their own before `blocks`: `testnet3`, `testnet4`, `signet`, `regtest`. Say which one with `NetworkMagic::TESTNET3`, `TESTNET4`, `SIGNET` or `REGTEST`. A folder without block files, the files of another network, a damaged file, a node that prunes: `NodeChain::open` refuses each, and says which it is.

To read them on another computer, copy the file `xor.dat` too: it holds the key that masks the others.

## Take one block out

This writes one block in a file, from its hash:

```rust,no_run
use std::path::Path;

use bitcoin2050_block_files::{BlockHash, NetworkMagic, NodeChain};

fn save_block(chain: &NodeChain, block_hash: &str) -> Result<(), Box<dyn std::error::Error>> {
    let block_hash: BlockHash = block_hash.parse()?;
    let (height, block) = chain.find(&block_hash).ok_or("this block is not on the chain")?;
    let mut reader = chain.reader();
    std::fs::write(format!("block-{height}.raw"), reader.read_block(block)?.bytes)?;

    if let Some(next) = chain.block_at(height + 1) {
        println!("block {height} is followed by {}", next.block_hash);
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let chain = NodeChain::open(Path::new("/home/me/.bitcoin/blocks"), NetworkMagic::MAINNET)?;
    save_block(&chain, "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f")
}
```

```text
block 0 is followed by 00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048
```

The block is in `block-0.raw`, as the network sends it. When you have its height and not its hash, `chain.block_at(height)` gives it.

## Find a transaction

This gives the height of the block that holds a transaction. It goes through the chain from the last block, where most of what people look for is:

```rust,no_run
use std::path::Path;

use bitcoin2050_block_files::{DeliveryError, NetworkMagic, NodeChain, Txid};

fn height_of(chain: &NodeChain, wanted: &Txid) -> Result<Option<u32>, DeliveryError> {
    let mut reader = chain.reader();
    for (height, block) in chain.blocks().rev() {
        let transactions = reader.read_block(block)?.decode()?.transaction_identifiers();
        if transactions.iter().any(|transaction| transaction.txid == *wanted) {
            return Ok(Some(height));
        }
    }
    Ok(None)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let chain = NodeChain::open(Path::new("/home/me/.bitcoin/blocks"), NetworkMagic::MAINNET)?;
    let wanted = "0e3e2357e806b6cdb1f70b54c3a3a17b6714ee1f0e68bebb44a74b1efd512098".parse()?;
    match height_of(&chain, &wanted)? {
        Some(height) => println!("in block {height}"),
        None => println!("in no block of the chain"),
    }
    Ok(())
}
```

```text
in block 1
```

It reads every block until the one that you look for. To ask more than once, go through the chain a single time, and keep the txids.

`decode` reads a block where it is, without copying it: its header, its transactions, their inputs, outputs and scripts are there too.

## See the blocks that lost

![Two blocks have the same height: chain.blocks gives the one that won, chain.stale_blocks the other.](https://bitcoin2050.org/pictures/block-files/one-that-won.svg)

Two miners sometimes find a block at the same height. The node keeps both. `chain.blocks()` has the one that won, and `chain.stale_blocks()` the other:

```rust
use bitcoin2050_block_files::NodeChain;

fn print_lost(chain: &NodeChain) {
    for block in chain.stale_blocks() {
        println!("{} lost, after {}", block.block_hash, block.previous_block_hash);
    }
}
```

## When the chain is not whole

![From files with holes, you have each piece of the chain that is there.](https://bitcoin2050.org/pictures/block-files/pieces.svg)

A pruned node has no first blocks, and one that still downloads has holes: `NodeChain::open` refuses both. This gives the pieces of chain that are there, and goes past the damage:

```rust,no_run
use std::path::Path;

use bitcoin2050_block_files::{
    BlockDirectory, BlockReader, FileEnd, NetworkMagic, order_by_header_links,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = Path::new("/home/me/.bitcoin/blocks");
    let directory = BlockDirectory::open(folder, NetworkMagic::MAINNET)?;

    // First the headers, to learn where each block is and which one follows which.
    let mut blocks = Vec::new();
    for file in directory.scan_all_files() {
        if let FileEnd::Damaged(error) = &file.scan.end {
            eprintln!("warning: {error}"); // what comes before the damage is still read
        }
        blocks.extend(file.scan.blocks);
    }
    let order = order_by_header_links(blocks);

    // Then the blocks themselves, piece by piece.
    let mut reader = BlockReader::new(&directory);
    for segment in &order.segments {
        println!("a piece of {} blocks", segment.blocks.len());
        for block in &segment.blocks {
            let bytes = reader.read_block(block)?.bytes;
            println!("{} {} bytes", block.block_hash, bytes.len());
        }
    }
    Ok(())
}
```

The first two blocks of the main network, alone in a folder, make one piece:

```text
a piece of 2 blocks
000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f 285 bytes
00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048 215 bytes
```

A file that is missing leaves a hole too, and the chain is refused. There is one exception: all the blocks of that file had lost, or came after the last one that is left. `chain.missing_file_numbers()` gives the numbers that no file has. A node that prunes leaves some; if yours does not, a file is missing.

The files do not say a height: only the first block of a whole chain tells where it starts. To follow a node day after day, keep the number of the last file and call `directory.scan_one_file` from there on.

## Read the coins that a block spent

![The files blk say which coins a block spends, the files rev what they held: together they give its fees.](https://bitcoin2050.org/pictures/block-files/spent-coins.svg)

A block names the coins it spends, and does not say what they hold. The node keeps that apart, in `rev00000.dat`, `rev00001.dat` and so on: the amount, the script and the height of each coin. They are read with a feature, which needs a C compiler for the curve of Bitcoin's keys:

```sh
cargo add bitcoin2050-block-files --features spent-coins
```

With them you have the date and the fees of every block, without an index of the chain:

```rust,no_run
use std::path::Path;

use bitcoin2050_block_files::{BlockReader, IndexedBlock, NetworkMagic, NodeChain, UndoReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let chain = NodeChain::open(Path::new("/home/me/.bitcoin/blocks"), NetworkMagic::MAINNET)?;
    let (mut blocks, mut undos) = (chain.reader(), chain.undo_reader());
    println!("height,time,transactions,fees_sats");
    for (height, block) in chain.blocks() {
        let decoded = blocks.read_block(block)?.decode()?;
        let (time, count) = (decoded.header.time, decoded.transactions.len());
        println!("{height},{time},{count},{}", fees_sats(&mut blocks, &mut undos, block)?);
    }
    Ok(())
}

fn fees_sats(
    blocks: &mut BlockReader,
    undos: &mut UndoReader,
    block: &IndexedBlock,
) -> Result<i64, Box<dyn std::error::Error>> {
    let coins = undos.read_undo(block)?.decode()?;
    let mut fees_sats = 0;
    for coin in coins.iter().flatten() {
        fees_sats += i64::try_from(coin.amount_sats)?;
    }
    // The first transaction takes the fees, and spends nothing.
    for transaction in blocks.read_block(block)?.decode()?.transactions.iter().skip(1) {
        for output in transaction.outputs() {
            fees_sats -= output.value().0;
        }
    }
    Ok(fees_sats)
}
```

On the test chain of the [repository](https://github.com/bitcoin-2050/block-files), `tests/data/node` with `NetworkMagic::REGTEST`, its last lines are:

```text
228,1797486930,7,1480
229,1797486932,7,1614
230,1797486935,7,1515
```

The time is in seconds since 1970, as the miner wrote it. For several threads, give each its own two readers, and a run of blocks that follow one another: the coins of the next block are found at once.

A node keeps these coins when it checks the block, some time after it has received it. While it catches up, the last blocks of its files have none yet: `UndoErrorKind::NoRecord`. Stop there, and read on later.

Nothing in these files says which block a record belongs to: the node keeps that in its database. This crate finds it from the checksum of each record, which covers the hash of the block before. Two blocks that follow the same one, when the chain took another way, are told apart by the keys and the amounts of their transactions, and by the record of the block that comes next. In the few cases where nothing tells, you get an error, and never the coins of the other one.

## When a file is damaged

You keep every block before the damage, and learn where it is:

```rust
use bitcoin2050_block_files::{BlockFileNumber, FileEnd, NetworkMagic, ObfuscationKey, scan_file};

fn main() {
    let not_a_block_file = [0x42; 100]; // a `File` does as well
    let number = BlockFileNumber(0); // the name that the errors give to it
    let scan =
        scan_file(&not_a_block_file[..], number, ObfuscationKey::NONE, NetworkMagic::MAINNET);

    println!("{} blocks", scan.blocks.len());
    if let FileEnd::Damaged(error) = scan.end {
        println!("{error}");
        println!("damaged from byte {} on", error.offset_bytes);
    }
}
```

```text
0 blocks
blk00000.dat at byte 0: the record starts with [42, 42, 42, 42], not with the network's magic (is it the right network, and is `xor.dat` in the folder?)
damaged from byte 0 on
```

For the files of a node, the program of [the section before](#when-the-chain-is-not-whole) does it for all of them, with their key.

**A node that was killed** forgets its last blocks. It starts again, writes blocks over them, and what stands after the new ones is of no chain any more: the middle of an old block, then whole ones whose parent is gone. That is no damage, and `NodeChain::open` gives the chain of the node; `leftovers` says where these bytes are. A block that is really missing looks alike, and two things tell them apart: the file `rev*.dat`, which holds the coins that each block of the chain spent, and the height that each block states. Without a proof, the blocks are refused.

**After a power cut**, there may be zeros in the place of the last blocks. The node has forgotten these too, and the chain ends before them. Until the node writes over them, the blocks that it has forgotten are whole, and still at the end of the chain here.

**A block that changed inside** is seen by nobody at the opening, which reads the headers, and a dozen blocks near the end. A header that changed is refused with its place. To know that the rest of a block is whole, compare what it holds with what its header says (`cargo add bitcoin2050-primitives`):

```rust
use bitcoin2050_primitives::{BlockIntegrity, BlockView};

/// `block` is what `decode()` gives of a block that the reader delivered.
fn is_whole(block: &BlockView<'_>) -> bool {
    block.integrity() == BlockIntegrity::Whole
}
```

The Merkle root alone would let a damaged signature through: it covers the transactions without their witnesses.

To write files of this kind, `encode_record` puts a block in the form that nodes read. It takes from 80 to 4,000,000 bytes, the size of a block, and refuses the rest.

## A register of your own

The records may be yours, the pages of a register for instance. Each one names the page before: whoever changes an old page has to write all the following ones again, and the hash of the last one, kept elsewhere, tells it. Start each page with a `BlockHeader` of 80 bytes, take a magic of your own, write with `encode_record`, and read the file back with `scan_file`.

**It reads the frame of each record, and nothing of what is inside.** Put the SHA-256 of the page in `merkle_root`, and compare it yourself when you read. Compare `previous_block_hash` too, with the hash of the header before.

What `scan.end` says of your file:

| How it ends | `scan.end` |
| --- | --- |
| whole | `Complete` |
| with zeros behind the last record: room kept, or a power cut | `PreallocatedTail` |
| with a record that was cut | `Damaged`, and its `kind` is `TruncatedRecord` |
| with something else than a record | `Damaged`, and its `kind` is `WrongMagic`; or `Leftover`, when it looks like a piece of an older record |

Only the first is good in a register. For the three others, cut the file at the end of the last page that you have checked, then go on. An error calls the file by the number that you gave, `blk00000.dat` for 0: say its name yourself, with `error.offset_bytes` and `error.kind`.

`sealed-files`, in the [cookbook](https://bitcoin2050.org/cookbook/block-files/), is a whole register of files made so.

## Recipes

Whole programs made with this crate, to run as they are and to take in your project: `cookbook play fees-by-day` shows the first one at work, once you have [the command](https://bitcoin2050.org/cookbook/#play-one).

| You want to | Take |
| --- | --- |
| make a table of every day, with its fees | [fees-by-day](https://bitcoin2050.org/cookbook/block-files/fees-by-day/) |
| find the block of a transaction | [find-transaction](https://bitcoin2050.org/cookbook/block-files/find-transaction/) |
| know each new block, without asking the node | [follow-node](https://bitcoin2050.org/cookbook/block-files/follow-node/) |
| list every block, with its height | [list-chain](https://bitcoin2050.org/cookbook/block-files/list-chain/) |
| save the blocks of a damaged disk | [rescue-blocks](https://bitcoin2050.org/cookbook/block-files/rescue-blocks/) |
| take one block out | [save-block](https://bitcoin2050.org/cookbook/block-files/save-block/) |
| show that your files have not changed | [sealed-files](https://bitcoin2050.org/cookbook/block-files/sealed-files/) |
| find a text in the whole chain | [search-chain](https://bitcoin2050.org/cookbook/block-files/search-chain/) |

It is also in [election-results](https://bitcoin2050.org/cookbook/trades/election-results/). [Every recipe](https://bitcoin2050.org/cookbook/all/), by trade or by a word.

## Check it yourself

```sh
git clone https://github.com/bitcoin-2050/block-files && cd block-files
cargo test
```

It takes a minute. Two more, for as long as you like, once you have `cargo install cargo-fuzz` and a nightly Rust:

| Command | What it does |
| --- | --- |
| `(cd fuzz && cargo +nightly fuzz run --fuzz-dir . scan_block_file)` | reads block files made of drawn bytes |
| `(cd fuzz && cargo +nightly fuzz run --fuzz-dir . spent_coins)` | does the same with the coins that a block spent |

- Blocks stored out of order, over several files, with branches that lost: they come back in the order of the chain, the others apart.
- Files damaged or cut: what is wrong is said with its file and its position, and what is sound is read.
- Files read while they are written, cut in the middle of the last block: the whole chain comes back.
- Two blocks of one parent, their records in any order, or one of them never added: each has its own coins.
- The files of a node, 231 blocks: the coins read for each block are those found by following the chain from its first block, and the records written again give the file of the node.
- The other files of the tests are written again by the tests: you can compare them byte for byte.

To read the code, start with `src/record.rs`, one block in its file, then `src/chain.rs`, the order, and `src/undo_file.rs`, the coins.

## Limits

It validates nothing: the chain it gives is the one with the most work in the files, by what the headers say. Of two with as much, it is the one whose blocks were all there first, and a node stays on that one too. A block that the node itself refused may be in its files, and seem to be the last one: ask the node, or wait for a few more.

Opening a chain takes some 520 bytes of memory for each block: half a gigabyte for the main network.

Rust 1.89 or later, on Linux, macOS and Windows.

## License

Copyright 2026 Mounir R'Quiba. Apache License 2.0: keep the LICENSE and NOTICE files if you reuse this code.

To report a bug or send a change, read [CONTRIBUTING.md](CONTRIBUTING.md) first. Part of [Bitcoin 2050](https://bitcoin2050.org).
