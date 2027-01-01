# `defra.tree`: A file tree kept in a collection

- **Parents:** ["defra"]

An app that embeds the node keeps files and folders in the database and works on them by path: it lists a folder, reads and writes a file, changes a part of one, and renames, moves, copies and removes. The tree is an ordinary collection with one document per file or folder, so its files have the access control, the history and the sync every document has, and any query reads it. The library over it is the `file-tree` crate. It stores nothing a query could not have stored.

# `defra.tree.shape`: One document is one file or one folder

- **Parents:** ["defra.tree"]
- **Scenarios:** ["tree::a_collection_without_the_fields_is_no_tree"]

A tree lives in a collection with the fields `name: String`, `parent: String`, `folder: Boolean`, `content: Blob` and `nonce: String`, and an index on `parent` and `name`. `nonce` is a random text every new entry gets, because a document's ID is made from its first content: without it a name that was renamed or removed could not be used again. `parent` is the `_docID` of the folder the entry is in, and the empty string at the top. A collection may have more fields, and a policy, and the library leaves them alone. A collection that lacks one of the five, or has it with another kind, is refused when the tree is opened: `not a file tree. Collection: Notes, Field: content`. A name is not empty, is not `.` or `..`, and has no `/` and no zero byte; any other is refused before anything is stored: `not a file name: ..`. A path that does not begin with `/` or has an empty step is refused as `not a path: music//a`.

# `defra.tree.path`: A path names an entry from the top

- **Parents:** ["defra.tree"]
- **Scenarios:** ["tree::a_path_that_leads_nowhere_or_through_a_file_is_refused", "tree::a_reader_sees_what_is_shared_and_changes_nothing"]

`/music/2026/talk.wav` is the entry `talk.wav` in the folder `2026` in the folder `music` at the top, and each step is one lookup in the index. A path that leads nowhere is refused with the path as it was asked: `no such file or folder: /music/2027`. A path through a file is refused as `not a folder: /music/2026/talk.wav`. A path with a step that is no name is refused as `not a file name: ..`. A folder the caller may not read leads nowhere for that caller, as any document it may not read is absent. A path may begin with the `_docID` of an entry in place of the top, which reaches a stray and what is in it: `bae-1a2b…/talk.wav`. The top is a folder and no entry, so moving or removing it is refused as `the top of the tree stays: /`.

# `defra.tree.list`: Listing a folder reads that folder only

- **Parents:** ["defra.tree"]
- **Scenarios:** ["tree::listing_reads_one_folder_in_pages", "tree::a_page_is_never_longer_than_asked_unless_one_name_goes_on"]

Listing answers the entries of one folder ordered by name, in pages that never split the entries of one name, each with its ID, its name, whether it is a folder, and for a file its hash and size. It reads the index of the parent and no piece of any file, so a folder of 10 files in a tree of 100000 is listed by reading 10 documents.

# `defra.tree.file`: A file is written, read and changed as a stream

- **Parents:** ["defra.tree"]
- **Scenarios:** ["tree::a_file_is_written_read_and_found_by_its_path", "tree::an_edit_changes_a_part_of_a_file", "tree::an_empty_file_is_a_file"]

Writing a file takes its bytes in chunks and ends with one write of the document, so a reader sees the old file or the new one and never a part. Reading gives the reader of `defra.blob.range.reader`, and changing a part gives the edit of `defra.blob.writer.edit`. Two people who change one file while they are apart both succeed; after they sync the later write is the file, and the other is in the document's history.

# `defra.tree.move`: A move or a rename writes one document and no bytes

- **Parents:** ["defra.tree"]
- **Scenarios:** ["tree::a_name_that_is_taken_is_refused", "moves::a_move_keeps_what_is_below_and_the_id", "moves::a_folder_is_not_moved_into_itself", "moves::a_name_is_free_again_after_a_move_and_a_removal", "moves::a_move_onto_a_taken_name_is_refused", "moves::a_copy_names_the_same_bytes"]

Renaming a file and moving it to another folder change the `name` and the `parent` of its document and nothing else, and everything below a moved folder comes along unwritten. A copy of a file names the same `{hash, size}` and stores no piece. A move of a folder into itself or below itself is refused: `a folder can not be moved into itself: /music`. Creating, moving or renaming onto a name the folder has already is refused as `already exists: /music/talk.wav`, while renaming an entry to the path it is shown at succeeds and the entry stays where it is shown, and the check and the write are one transaction. So is every path they name: what another caller moves meanwhile is found where it is, or the change is refused. Two writers who take one name in the same moment may both succeed; then both entries stay, as when they were made apart (`defra.tree.apart`).

# `defra.tree.remove`: Removing a folder takes what is in it

- **Parents:** ["defra.tree"]
- **Scenarios:** ["moves::a_full_folder_goes_only_when_asked", "moves::a_removal_leaves_the_folder_the_removed_one_is_shown_in"]

Removing a file deletes its document. Removing a folder that has entries is refused as `folder is not empty: /music`, unless the caller asks for everything in it; then the folder and all that is below it go in one transaction, or nothing does. What is below is what the tree shows there: of two folders that lead to each other, removing the inner one leaves the one it is shown in. What the caller may not read does not keep a folder: it is left a stray (`defra.tree.apart`).

# `defra.tree.apart`: What people do apart never loses a file

- **Parents:** ["defra.tree"]
- **Scenarios:** ["tree::one_name_twice_shows_the_second_apart", "moves::what_was_put_into_a_removed_folder_is_a_stray", "moves::a_ring_shows_its_smallest_folder_apart", "moves::a_folder_of_a_ring_moves_within_what_is_shown", "moves::a_rename_in_place_moves_nothing_else", "moves::a_stray_moves_into_a_folder_and_is_removed", "apart::two_folders_moved_into_each_other_show_one_tree", "apart::a_file_put_into_a_removed_folder_is_a_stray_on_both", "apart::one_name_taken_twice_stays_two_files_on_both", "apart::a_rename_and_an_edit_of_one_file_both_stay"]

Two people move, rename and remove while they are apart, and after they sync everyone who holds the same documents is shown the same tree. Nothing is repaired in the background: the tree is read from the documents by these rules.

- One removes a folder while the other puts something into it. What was put there is a stray: it is not under the folder any more, and it is listed with the strays.
- One moves the folder `1` into `2` while the other moves `2` into `1`. The two now lead to each other. The one with the smaller `_docID` is a stray and the other stays in it. The same holds for a longer ring: one folder of it is a stray, and the others keep their places.
- Both create `/music/talk.wav`. Both files stay. The one with the smaller `_docID` is found by that name, and the other is shown as `talk (<first 8 characters of its _docID after bae->).wav` and found by that name. When a file is really called so, it is found by that name and the other by its `_docID`.

The strays are listed on their own, as a folder the tree does not store, and listing them reads the whole tree's names and parents. A stray is read, moved, renamed and removed like any entry. Moving a folder out of a ring also puts the ring's stray at the top, or it would follow the moved folder.
