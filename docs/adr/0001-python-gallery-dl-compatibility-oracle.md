# Python gallery-dl is the compatibility oracle

ALD defines extractor parity against gallery-dl's Python extractors and public test fixtures, pinned to gallery-dl `1.32.22`. Expected routing, options, metadata, and output behavior come from that baseline; moving to a newer gallery-dl release is a deliberate fixture refresh, not automatic tracking of upstream head. This trades independence from Python for an unambiguous definition of compatibility.
