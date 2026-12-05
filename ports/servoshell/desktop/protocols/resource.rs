/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! This protocol handler loads files from the <resources_dir_path()>/protocol/resource directory,
//! sanitizing the path to prevent path escape attacks.
//! For security reasons, loads are only allowed if the referrer has a 'resource' or
//! 'servo' scheme.

use std::fs::File;
use std::future::Future;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;

use flate2::read::GzDecoder;
use headers::{ContentType, HeaderMapExt};
use servo::protocol_handler::{
    DoneChannel, FILE_CHUNK_SIZE, FetchContext, NetworkError, ProtocolHandler, RelativePos,
    Request, ResourceFetchTiming, Response, ResponseBody,
};
use tokio::sync::mpsc::unbounded_channel;

#[derive(Default)]
pub struct ResourceProtocolHandler {}

impl ResourceProtocolHandler {
    pub fn response_for_path(
        request: &mut Request,
        done_chan: &mut DoneChannel,
        context: &FetchContext,
        path: &str,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        let resource_dir = crate::resources::resource_protocol_dir_path();
        let (open_path, compressed) = resolve_resource_path(&resource_dir, path)
            .ok_or_else(|| Box::pin(std::future::ready(Response::network_error(
                NetworkError::ResourceLoadError("Invalid path".to_owned()),
            ))))?;

        let response = if let Ok(file) = File::open(open_path) {
            let mut response = Response::new(
                request.current_url(),
                ResourceFetchTiming::new(request.timing_type()),
            );
            let file: Box<dyn Read + Send> = if compressed {
                Box::new(GzDecoder::new(file))
            } else {
                Box::new(file)
            };
            let reader = BufReader::with_capacity(FILE_CHUNK_SIZE, file);

            // Set Content-Type header.
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            response.headers.typed_insert(ContentType::from(mime));

            // Setup channel to receive cross-thread messages about the file fetch
            // operation.
            let (mut done_sender, done_receiver) = unbounded_channel();
            *done_chan = Some((done_sender.clone(), done_receiver));

            *response.body.lock() = ResponseBody::Receiving(vec![]);

            context.filemanager.fetch_file_in_chunks(
                &mut done_sender,
                reader,
                response.body.clone(),
                context.cancellation_listener.clone(),
                RelativePos::full_range(),
            );

            response
        } else {
            Response::network_error(NetworkError::ResourceLoadError(
                "Opening file failed".to_owned(),
            ))
        };

        Box::pin(std::future::ready(response))
    }
}

/// Resolve the resource `path` in resource_dir.
///
/// This function ensures that `path` is inside resource_dir.
/// `path` may not contain non-normal components (e.g. `..`, `.`, `C:\`, `/`).
/// We assume the resource directory is trusted and won't change between canonicalizing
/// and opening the file.
fn resolve_resource_path(resource_dir: &Path, path: &str) -> Option<(PathBuf, bool)> {
    // TODO: Why do we require the leading `/`? Was it intended as a protection against
    // absolute path injection?
    let path = path.strip_prefix('/')?;
    // We do a check here for paths that could lead outside the resource directory
    // and return early, since our `canonicalize` based check below could lead to network
    // accesses on Windows (The current std implementation on windows does a file create:
    // <https://doc.rust-lang.org/std/fs/fn.canonicalize.html#platform-specific-behavior>)
    let all_components_normal = Path::new(path)
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if path.is_empty() || !all_components_normal {
        return None;
    }

    let resource_dir = resource_dir.canonicalize().ok()?;
    let resolve = |path: &str| {
        let file = resource_dir.join(path).canonicalize().ok()?;
        (file.starts_with(&resource_dir) && file.is_file()).then_some(file)
    };
    if let Some(file) = resolve(path) {
        return Some((file, false));
    }
    // Packaged builds ship some large resources gzip-compressed (see `./mach package`).
    resolve(&format!("{path}.gz")).map(|file| (file, true))
}

impl ProtocolHandler for ResourceProtocolHandler {
    fn load(
        &self,
        request: &mut Request,
        done_chan: &mut DoneChannel,
        context: &FetchContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        let url = request.current_url();

        // TODO: Check referrer.
        //       We unexpectedly get `NoReferrer` for all requests from the newtab page.

        Self::response_for_path(request, done_chan, context, url.path())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use servo::ServoUrl;

    use super::resolve_resource_path;

    #[test]
    fn resolves_plain_and_gzip_resources() {
        let resources = tempfile::tempdir().unwrap();
        let plain = resources.path().join("config.css");
        let compressed = resources.path().join("license.html.gz");
        fs::write(&plain, b"plain").unwrap();
        fs::write(&compressed, b"gzip fallback").unwrap();
        assert_eq!(
            resolve_resource_path(resources.path(), "/config.css"),
            Some((plain.canonicalize().unwrap(), false)),
        );
        assert_eq!(
            resolve_resource_path(resources.path(), "/license.html"),
            Some((compressed.canonicalize().unwrap(), true)),
        );
    }

    #[test]
    fn rejects_extra_leading_slash() {
        let resources = tempfile::tempdir().unwrap();
        fs::write(resources.path().join("resource.css"), b"resource").unwrap();
        let url = ServoUrl::parse("resource:////resource.css").unwrap();
        assert!(resolve_resource_path(resources.path(), url.path()).is_none());
    }

    #[test]
    fn rejects_parent_directory_components() {
        let resources = tempfile::tempdir().unwrap();
        fs::create_dir(resources.path().join("nested")).unwrap();
        fs::write(resources.path().join("resource.css"), b"resource").unwrap();
        assert!(resolve_resource_path(resources.path(), "/nested/../resource.css").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_resources_symlinked_outside_directory() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let resources = temporary.path().join("resources");
        let other_dir = temporary.path().join("other-directory");
        fs::create_dir(&other_dir).unwrap();
        let resource = other_dir.join("resource.css");
        fs::write(&resource, b"outside resource directory").unwrap();
        symlink(&resource, resources.join("a.css")).unwrap();
        symlink(&resource, resources.join("b.css.gz")).unwrap();
        symlink(&other_dir, resources.join("linked-directory")).unwrap();

        for path in [
            "/a.css",
            "/b.css",
            "/linked-directory/resource.css",
        ] {
            assert!(resolve_resource_path(&resources, path).is_none(), "{path}");
        }
    }
}
