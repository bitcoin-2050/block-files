# Test data

`node/` holds the files of a node, in a test chain (regtest) of 231 blocks: 950 transactions besides the first block's, and 1,762 inputs that spend a coin. The files are as the node wrote them, but for the zeros at their end, of which 512 are kept.

| File | SHA-256 |
| --- | --- |
| `node/blk00000.dat` | `e8b17fe7e8b9fc09dc0666f64fcbca00ff9bff8b1e0cdf4dbdb1d08a5354e423` |
| `node/rev00000.dat` | `114c50e0216133dff929cb0b56cad99a3a6d4384e31b115c425fcfce4328f147` |
| `node/xor.dat` | `82a9a29eb673861d58102ca0e339f5706ce22ddaa6c43cdf94f0a826c41c9a00` |

The other folders are written by the tests: `cargo test --test fixtures -- --ignored`.
