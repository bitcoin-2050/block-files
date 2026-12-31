# Changelog

Versions follow [semantic versioning](https://semver.org).

## 1.0.0

First version. Reads the files where a Bitcoin node keeps its blocks, `blk00000.dat` and the next ones, and gives the blocks in the order of the chain.

- Open the folder `blocks` of a node, stopped or running, and get the whole chain with its heights: `NodeChain::open`, `NodeChain::blocks`.
- Find a block by its height or by its hash: `NodeChain::block_at`, `NodeChain::find`.
- List the blocks that lost their place on the chain: `NodeChain::stale_blocks`.
- Read a block back, with the hash of its header checked, and decode it in place: `BlockReader`, `DeliveredBlock::decode`.
- Read the coins that a block spent, as the node wrote them in its files `rev*.dat`: `UndoReader`, `DeliveredUndo`.
- Decode these coins, height, amount and script, with the feature `spent-coins`: `SpentCoin`, `decode_spent_coins`.
- Say which network the files are of, or give the four bytes of a chain of your own: `NetworkMagic`.
- Read files that a node masks, with the key of its `xor.dat`: `ObfuscationKey`, `OBFUSCATION_KEY_FILE_NAME`.
- Go through the files of a node that prunes or still downloads, one by one or all at once: `BlockDirectory`, `FileScanOutcome`.
- Put the blocks of any set of files in order, piece by piece, stale and duplicate blocks apart: `order_by_header_links`, `ChainOrder`.
- List the blocks of one file, or of any source of bytes, with their place in it: `scan_file`, `PositionedBytes`, `BlockLocation`.
- Know how a file ends, whole, with zeros, with an older writing or damaged, and at which byte: `FileEnd`, `ScanError`.
- Find what a killed node left after its last block: `NodeChain::leftovers`, `BlockDirectory::without_older_writing`.
- Know which file numbers are missing: `NodeChain::missing_file_numbers`.
- Know why a folder, a block or its coins cannot be read: `NodeChainError`, `DirectoryError`, `DeliveryError`, `UndoError`.
- Write a block, a page of your own or the coins that a block spent, in the form of these files: `encode_record`, `encode_undo_record`.
- Print the hash of each block of mainnet, or the fees that each took, with the examples `list_blocks` and `list_fees`.
- The files of the node are read, never written; open one by yourself with `BlockDirectory::open_file` or `BlockDirectory::open_undo_file`.
- No block is validated: the chain is the one with the most work in the files, by what the headers say.
- Rust 1.89 or later, on Linux, macOS and Windows, without `unsafe` code; the feature `spent-coins` needs a C compiler.
