// SPDX-License-Identifier: ISC

use super::*;

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

#[test]
fn the_loader_is_the_line_named_by_a_path_and_the_vdso_is_in_no_file() {
    let listing = "\tlinux-vdso.so.1 (0x00007f1c5d5f2000)
\tlibasound.so.2 => /usr/lib/libasound.so.2 (0x00007f1c5a000000)
\tlibgcc_s.so.1 => /usr/lib/libgcc_s.so.1 (0x00007f1c5d5a0000)
\tlibm.so.6 => /usr/lib/libm.so.6 (0x00007f1c59ef0000)
\tlibc.so.6 => /usr/lib/libc.so.6 (0x00007f1c59c00000)
\t/lib64/ld-linux-x86-64.so.2 => /usr/lib64/ld-linux-x86-64.so.2 (0x00007f1c5d5f4000)
";
    assert_eq!(
        linked(listing),
        Ok(Linked {
            loader: PathBuf::from("/usr/lib64/ld-linux-x86-64.so.2"),
            libraries: paths(&[
                "/usr/lib/libasound.so.2",
                "/usr/lib/libgcc_s.so.1",
                "/usr/lib/libm.so.6",
                "/usr/lib/libc.so.6",
            ]),
        })
    );
}

#[test]
fn a_loader_listed_without_an_arrow_is_at_the_path_that_names_it() {
    let listing = "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f59a7c00000)
\t/lib64/ld-linux-x86-64.so.2 (0x00007f59a7f3b000)
";
    assert_eq!(
        linked(listing),
        Ok(Linked {
            loader: PathBuf::from("/lib64/ld-linux-x86-64.so.2"),
            libraries: paths(&["/lib/x86_64-linux-gnu/libc.so.6"]),
        })
    );
}

#[test]
fn a_library_ldd_did_not_find_is_named_in_the_error() {
    let listing = "\tlibasound.so.2 => not found
\t/lib64/ld-linux-x86-64.so.2 (0x00007f59a7f3b000)
";
    assert_eq!(linked(listing), Err("ldd did not find libasound.so.2".to_owned()));
}

#[test]
fn a_program_with_no_loader_is_an_error() {
    assert_eq!(
        linked("\tstatically linked\n"),
        Err("ldd named no loader: \"\\tstatically linked\\n\"".to_owned())
    );
}
