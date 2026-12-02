//! The two calls of `below_write` that need the system's own API: telling Windows to delete the file behind an open handle,
//! for a file a device was sending that did not arrive whole, and reading the 128-bit id of the file behind a handle. Like
//! `win_attrs`, it is one of the few modules that may use `unsafe`.
#![allow(
    unsafe_code,
    reason = "SetFileInformationByHandle and GetFileInformationByHandleEx; see `delete_with_handle` and `file_id`"
)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FILE_ID_INFO, FileDispositionInfo, FileIdInfo, GetFileInformationByHandleEx,
    SetFileInformationByHandle,
};

/// Marks the file behind `file` to be deleted when its last handle is closed. `file` must have been opened with the `DELETE`
/// access. The file that is deleted is the one the handle holds, whatever its path leads to now.
pub(super) fn delete_with_handle(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let size = size_of::<FILE_DISPOSITION_INFO>() as u32;

    // SAFETY: `file` is an open handle for the whole call, and `AsRawHandle` gives the same kind of handle that `HANDLE`
    // is. `info` is a fully initialised `FILE_DISPOSITION_INFO` (the `repr(C)` struct that class `FileDispositionInfo`
    // reads) on this stack frame, and `size` is its exact size, so the call reads only inside it and keeps no pointer
    // after it returns. A failure is reported by a zero result and nothing else is touched.
    let done = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size,
        )
    };

    if done == 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(())
}

/// The volume serial number and the 128-bit file id of what the handle `file` holds (`FileIdInfo`). Fails on a volume that
/// has no such id (FAT), which the caller answers with the 64-bit index of the handle.
pub(super) fn file_id(file: &File) -> io::Result<(u64, u128)> {
    let mut info = FILE_ID_INFO {
        VolumeSerialNumber: 0,
        FileId: Default::default(),
    };
    let size = size_of::<FILE_ID_INFO>() as u32;

    // SAFETY: `file` is an open handle for the whole call, and `AsRawHandle` gives the same kind of handle that `HANDLE`
    // is. `info` is a fully initialised `FILE_ID_INFO` (the `repr(C)` struct that class `FileIdInfo` fills) on this stack
    // frame, exclusively borrowed for the call, and `size` is its exact size, so the call writes only inside it and keeps no
    // pointer after it returns. A failure is reported by a zero result and `info` is then not read.
    let done = unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo, (&raw mut info).cast(), size) };

    if done == 0 {
        return Err(io::Error::last_os_error());
    }

    Ok((info.VolumeSerialNumber, u128::from_le_bytes(info.FileId.Identifier)))
}
