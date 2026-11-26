# Mobile contract baseline

The November 26 router fixture covers the 61 operations in the shipped Swift inventory. The fixture uses synthetic accounts and local responses.
It exercises the HTTP method on each operation and the response fields listed in the matrix. It compares both downloads with their stored bytes.
The barcode success case uses a recorded product shape. Its HTTP case sends an invalid barcode before external lookup.

The baseline Linux Core build failed because the package omitted the Crypto module. The portable test package now pins Swift Crypto on Linux.
The review fixture contains a synthetic router response with fixed observation and report IDs. Both the Rust and Swift suites read it.

The current mobile jobs screen reads the first 100 jobs in job ID order. The fixture exercises a second page.
The single-row editor uses English conflict messages to trigger a reload. The router fixture pins the English and Chinese messages.
The portable run covers shared readers and queue logic. Installed-app session and background-transfer tests require their respective platforms.
