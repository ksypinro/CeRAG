//! Licence detection (CON-040): `SPDX-License-Identifier` headers in source files, and licence files
//! recognised by their text.
//!
//! Recognition looks for each licence's distinctive sentences, not the whole text, so a licence file
//! with a different copyright line or light reformatting is still recognised. A file that matches no
//! known licence is recorded with an empty identifier.

/// Whether a path is a licence file: `LICENSE`, `LICENCE`, `COPYING`, `UNLICENSE`, with an optional
/// extension or suffix (`LICENSE-MIT`, `LICENSE.txt`), or a file in a REUSE `LICENSES/` directory.
pub fn is_licence_file(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let stem = base.split('.').next().unwrap_or(&base);
    let named = ["license", "licence", "copying", "unlicense"].iter().any(|n| {
        stem == *n
            || stem
                .strip_prefix(n)
                .is_some_and(|r| r.starts_with('-') || r.starts_with('_'))
    });
    let ext_ok = matches!(
        base.rsplit_once('.').map(|(_, e)| e),
        None | Some("txt" | "md" | "rst")
    ) || base.starts_with("license-")
        || base.starts_with("licence-");
    named && ext_ok || path.contains("LICENSES/") && base.ends_with(".txt")
}

fn norm(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
        .replace(['“', '”'], "\"")
}

/// The SPDX identifier of a licence text, if recognised.
pub fn classify(text: &str) -> Option<String> {
    let t = norm(&text.chars().take(40_000).collect::<String>());
    let has = |s: &str| t.contains(s);
    let id = if has("gnu affero general public license") {
        if has("version 3") { "AGPL-3.0" } else { return None }
    } else if has("gnu lesser general public license") {
        if has("version 3") { "LGPL-3.0" } else { "LGPL-2.1" }
    } else if has("gnu library general public license") {
        "LGPL-2.0"
    } else if has("gnu general public license") {
        if has("version 3, 29 june 2007") || has("version 3") && !has("version 2, june 1991") {
            "GPL-3.0"
        } else if has("version 2") {
            "GPL-2.0"
        } else {
            return None;
        }
    } else if has("apache license") && has("version 2.0") {
        "Apache-2.0"
    } else if has("mozilla public license") && (has("version 2.0") || has("v. 2.0")) {
        "MPL-2.0"
    } else if has("eclipse public license - v 2.0") || has("eclipse public license version 2.0") {
        "EPL-2.0"
    } else if has("eclipse public license - v 1.0") {
        "EPL-1.0"
    } else if has("boost software license - version 1.0") {
        "BSL-1.0"
    } else if has("this is free and unencumbered software released into the public domain") {
        "Unlicense"
    } else if has("cc0 1.0 universal") {
        "CC0-1.0"
    } else if has("permission is hereby granted, free of charge, to any person obtaining a copy") {
        "MIT"
    } else if has(
        "permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted",
    ) {
        if has("provided that the above copyright notice and this permission notice appear in all copies") {
            "ISC"
        } else {
            "0BSD"
        }
    } else if has(
        "redistribution and use in source and binary forms, with or without modification, are permitted",
    ) {
        if has("neither the name") || has("names of its contributors may be used") {
            "BSD-3-Clause"
        } else {
            "BSD-2-Clause"
        }
    } else if has("this software is provided 'as-is', without any express or implied warranty")
        && has("altered source versions must be plainly marked")
    {
        "Zlib"
    } else if has("python software foundation license") {
        "PSF-2.0"
    } else {
        return None;
    };
    Some(id.to_string())
}

/// The licence expression of an `SPDX-License-Identifier` line in the first 4 KiB of a file.
pub fn spdx_header(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(4096)];
    let text = String::from_utf8_lossy(head);
    let i = text.find("SPDX-License-Identifier:")?;
    let rest = &text[i + "SPDX-License-Identifier:".len()..];
    let line = rest.lines().next().unwrap_or("");
    let expr = line
        .trim()
        .trim_end_matches("*/")
        .trim_end_matches("-->")
        .trim_end_matches("#}")
        .trim_end_matches("--%>")
        .trim();
    let ok = !expr.is_empty()
        && expr.len() <= 200
        && expr
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " .-+():".contains(c));
    ok.then(|| expr.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn licence_files_and_texts() {
        for p in [
            "LICENSE",
            "LICENSE.md",
            "licence.txt",
            "COPYING",
            "LICENSE-APACHE",
            "pkg/LICENSE-MIT",
            "LICENSES/MIT.txt",
        ] {
            assert!(is_licence_file(p), "{p}");
        }
        for p in ["src/license.rs", "license_check.py", "docs/licenses.html"] {
            assert!(!is_licence_file(p), "{p}");
        }
        let mit = "MIT License\n\nCopyright (c) 2024 Someone\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software...";
        assert_eq!(classify(mit).as_deref(), Some("MIT"));
        assert_eq!(classify("                                 Apache License\n                           Version 2.0, January 2004").as_deref(), Some("Apache-2.0"));
        let bsd3 = "Redistribution and use in source and binary forms, with or without\nmodification, are permitted provided that... 3. Neither the name of the copyright holder";
        assert_eq!(classify(bsd3).as_deref(), Some("BSD-3-Clause"));
        assert_eq!(
            classify("GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007").as_deref(),
            Some("GPL-3.0")
        );
        assert_eq!(classify("All rights reserved. Do not copy."), None);
        assert_eq!(
            spdx_header(b"// SPDX-License-Identifier: Apache-2.0 OR MIT\nfn main() {}").as_deref(),
            Some("Apache-2.0 OR MIT")
        );
        assert_eq!(
            spdx_header(b"/* SPDX-License-Identifier: GPL-2.0-only */").as_deref(),
            Some("GPL-2.0-only")
        );
        assert_eq!(
            spdx_header(b"<!-- SPDX-License-Identifier: CC-BY-4.0 -->").as_deref(),
            Some("CC-BY-4.0")
        );
        assert_eq!(spdx_header(b"no header here"), None);
    }
}
