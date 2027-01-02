//! What the files module asks the authorizer (`kernel::Authorizer`), and
//! the policies it ships, in `policies/`.
//!
//! Users work with their own files through `FilesSelfService`, which is
//! attached to every signed-in user (`authenticated`). `FilesReadOnlyAccess`
//! reads anyone's files and is attached to no role: files can be private
//! documents, so who may read other people's is each project's decision.
//! The access module checks every policy against [`MODULE_ACCESS`].

use kernel::{AccessRequest, Action, BuiltInPolicy, ConditionKey, ModuleAccess, ResourceType};

use crate::{File, FileId};

pub const UPLOAD_FILE: Action = Action::new("files:UploadFile");
/// Reading a file: its record and its content.
pub const GET_FILE: Action = Action::new("files:GetFile");
pub const LIST_FILES: Action = Action::new("files:ListFiles");
pub const DELETE_FILE: Action = Action::new("files:DeleteFile");

/// Who owns the file, whose files are listed, or who uploads one.
/// `"${principal:Id}"` in a condition means the caller.
pub const OWNER_ID: ConditionKey = ConditionKey::new("files:OwnerId");
/// The file's media type without parameters, lowercased: `image/png`. It is
/// the type that the uploader gives. Where files of that type begin in a way
/// of their own ([`ContentType::signatures`]), an upload that does not
/// begin so is refused: any other type is the uploader's word alone.
///
/// [`ContentType::signatures`]: crate::ContentType::signatures
pub const CONTENT_TYPE: ConditionKey = ConditionKey::new("files:ContentType");
/// The size of the file's content, in bytes, for the `Numeric…` operators.
pub const SIZE: ConditionKey = ConditionKey::new("files:Size");

/// Every file: what listing files acts on.
pub const ALL_FILES: &str = kernel::urn!("files", "file", "*");

/// `urn:bento::files:file/<id>`.
pub fn file(id: FileId) -> String {
    kernel::urn("files", "file", id)
}

/// A request to perform `action` on `file`, with its facts: owner, media
/// type and size.
pub fn on_file(action: Action, file: &File) -> AccessRequest {
    with_facts(action.on(self::file(file.id())), file)
}

/// A request to perform `action` on every file, [`ALL_FILES`], with the
/// facts of `file`: what a list asks about each file on its page
/// (ADR 0071). It names no file, so that a refusal names none either.
pub fn on_listed_file(action: Action, file: &File) -> AccessRequest {
    with_facts(action.on(ALL_FILES), file)
}

fn with_facts(request: AccessRequest, file: &File) -> AccessRequest {
    request
        .with(OWNER_ID, file.owner_id().as_uuid())
        .with(CONTENT_TYPE, file.content_type().essence())
        .with(SIZE, file.size_bytes())
}

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "files",
    actions: &[UPLOAD_FILE, GET_FILE, LIST_FILES, DELETE_FILE],
    resource_types: &[ResourceType::new("file")],
    condition_keys: &[OWNER_ID, CONTENT_TYPE, SIZE],
    policies: &[
        BuiltInPolicy {
            name: "FilesSelfService",
            description: "Upload, read, list and delete your own files.",
            document: include_str!("../policies/FilesSelfService.json"),
            attach_to: &["authenticated"],
        },
        BuiltInPolicy {
            name: "FilesReadOnlyAccess",
            description: "Read and list anyone's files. Not attached to any role by default.",
            document: include_str!("../policies/FilesReadOnlyAccess.json"),
            attach_to: &[],
        },
    ],
    revision: 1,
    retired_policies: &[],
};

#[cfg(test)]
mod tests {
    use kernel::Timestamp;
    use uuid::Uuid;

    use super::*;
    use crate::{ContentType, FileName, OwnerId};

    #[test]
    fn requests_about_a_file_carry_its_facts() {
        let owner = Uuid::now_v7();
        let file = File::upload(
            OwnerId::from_uuid(owner),
            FileName::parse("notes.txt").unwrap(),
            ContentType::parse("text/plain; charset=utf-8").unwrap(),
            42,
            Timestamp::from_timestamp(0, 0).unwrap(),
        );

        let request = on_file(DELETE_FILE, &file);

        assert_eq!(
            request.resource(),
            format!("urn:bento::files:file/{}", file.id())
        );
        assert_eq!(request.values(OWNER_ID), Some(&[owner.to_string()][..]));
        assert_eq!(
            request.values(CONTENT_TYPE),
            Some(&["text/plain".to_owned()][..])
        );
        assert_eq!(request.values(SIZE), Some(&["42".to_owned()][..]));

        let listed = on_listed_file(DELETE_FILE, &file);
        assert_eq!(listed.resource(), ALL_FILES, "it names no file");
        assert_eq!(listed.context(), request.context(), "the same facts");
    }
}
