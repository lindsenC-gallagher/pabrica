# REST API page

## What it does

A sidebar page for building and sending HTTP requests, like Postman. Requests live in collections. Environments hold variables such as the base URL and tokens. You send a request and see its status, headers, timing and a pretty body.

## Files, so other tools can read them

- **Collections** are `.http` files, the format VS Code REST Client and JetBrains HTTP Client read.
- **Environments** are an `http-client.env.json` beside them.
- **Secrets** are never in either file. An environment names a keystore entry instead.

Both can live in git or chezmoi.

```http
@api = {{host}}/api

### List cardholders
GET {{api}}/cardholders
    ?top=10
Authorization: GGL-API-KEY {{token}}

###
# @name create
POST {{api}}/cardholders
Content-Type: application/json

{ "firstName": "Sam" }
```

```json
{
  "$shared": { "version": "v2" },
  "dev": { "host": "https://cc.local", "token": { "keystore": "rest:dev" } }
}
```

## The file engine (crate `pabrica-http`)

The crate has no UI, no I/O and does not send anything. It does three things:

1. **`parse_http`** reads a `.http` file into its variables and requests.
2. **`parse_env`** reads the env file. `Environments::vars(name)` gives one environment over `$shared`.
3. **`resolve`** fills in every `{{name}}` in the URL, headers and body, ready to send.

### What the parser reads

| Written | Read as |
|---|---|
| `### Name` | Starts a new request; the text names it. |
| `# @name create` | Names the request (wins over the `###` text). |
| `@name = value` | A file variable. It may use other variables. |
| `#` or `//` lines | Comments, also among the headers. |
| `GET url HTTP/1.1` | Method, URL; the version is ignored. A bare URL is a GET. |
| Lines starting `?` or `&` | Carry on the URL's query. |
| `Name: value` | Headers, up to the first blank line. |
| The rest | The body. `< ./file` alone means "send this file". |

`lines` and `tokens` (`scan.rs`) say what each line and each part of it is, for the editor's colours. They never fail, so they also read a half-typed file. Sending, colours and hover all find `{{name}}` with the same function, `placeholders`.

A broken line is an error naming its line number, such as `line 7: expected a header (Name: value)`.

### How variables fill in

- **File first:** a file variable wins over an environment variable of the same name. The last one written wins.
- **Environment next:** text, numbers and true/false are used as written.
- **Secrets last:** `{ "keystore": "rest:dev" }` is read from the OS keystore only when the request is resolved. A missing entry is an error. A secret may be in the path, the query, a header or the body, never in the address before the path. `https://{{secret}}@host/` is refused, because the secret could name another host (`ResolveError::HostNotPlain`). A dynamic value such as `{{$randomInt}}` is refused there too, because the import check could not name a host that changes with each send.
- **Errors:** every unknown name is listed at once. Variables that refer to each other in a loop stop after 10 steps.
- **Dynamic variables:** made fresh on each send, as VS Code REST Client defines them. `$processEnv` and `$dotenv` are left out, so a file cannot send the engine's environment to its host; they show as unknown. So does an offset that goes past what a JavaScript date can hold, about 270,000 years.

| Written | Gives |
|---|---|
| `{{$guid}}`, `{{$uuid}}` | A new version 4 UUID. |
| `{{$timestamp}}`, `{{$timestamp -1 d}}` | Seconds since 1970 UTC, moved by an optional offset. |
| `{{$randomInt 1 10}}` | A whole number from 1 up to but not 10. With no numbers, 0 to 999. |
| `{{$datetime iso8601}}`, `{{$datetime rfc1123 1 h}}` | UTC: `2024-01-31T22:30:15.250Z` or `Wed, 31 Jan 2024 22:30:15 GMT`. |
| `{{$localDatetime iso8601}}` | Local time: `2024-02-01T11:30:15+13:00`, or `rfc1123` with `+1300`. |

Offsets are a number and a unit: `y`, `M`, `w`, `d`, `h`, `m`, `s` or `ms`. Custom date formats are not read.

## Decisions

- **Own parser (2026-12-22).** No maintained Rust crate reads `.http` files: `httpfile` 0.1 is a one-release codegen tool, and `dothttp` adds its own scripting language. The format is small, so pabrica reads it itself.
- **Secret references in the env file (2026-12-22).** JetBrains keeps secrets in a second, private env file. pabrica keeps none on disk: `{ "keystore": key }` points at the OS keystore. Other tools show the reference as an object they cannot use, which is safe.
- **The whole file in one editor (2026-12-22).** As in VS Code REST Client and JetBrains, the cursor picks the request to send. Editing one request in its own box would need splicing it back and would hide the file variables.
- **The page reads and writes the folder itself (2026-12-22),** as the DevOps page does with dashboard files. Only sending goes through the engine, because only sending needs secrets.

## The page

Open it with **Alt+P** (Space r in vim style), or **REST** in the sidebar. Settings → General → **REST page** (`features.rest`, on by default) hides it and makes `rest.send` refuse.

- **Where the files are:** `<config>/rest/`, such as `~/.config/pabrica/rest/`. The top of the page shows the last two folders. Hover for the full path; right-click to copy it.
- **Toolbar:** in a narrow window the buttons move to a second line, so every one stays on screen (`every_toolbar_button_fits_beside_the_sidebar_at_the_smallest_window`).
- **Left:** each `.http` file, the requests of the open one, then **Environments** (`http-client.env.json`). Clicking a request puts the cursor on it.
- **Rename a file:** press F2 for the open file, double-click a name, or right-click it and pick **Rename**. A box opens over the name with everything but `.http` selected. Enter renames, Esc cancels.
  - The file stays open and selected, with its cursor, unsaved edits and history. A rename does not save the file.
  - `.http` is added when you leave it out. A name in use, or one Windows cannot hold (`con`, `a|b`), is refused with the reason under the box. Another file is never overwritten.
  - Changing only the case works (`cc.http` to `CC.http`). The environments file keeps its name.
- **Unsaved edits** stay when you open another file. The file shows ` *` in the list until you open it again and save it. Closing pabrica asks first, and a Windows logoff keeps them for the next start.
- **Discard text that has no file:** a `name (recovered).http`, the environments template, or unsaved edits to a file that was deleted outside pabrica have only their text here, and closing pabrica asks about it each time. `Ctrl+Shift+Delete`, the **Discard** button, or right-click → **Discard** drops it. It asks first: `Alt+D` discards, Esc keeps. On a file that is on disk, the same key asks to delete it (below). The key acts on the open file, or on the list's cursor. An agent cannot run it through the API (tests `an_unsaved_file_that_was_never_on_disk_can_be_discarded`, `edits_to_a_file_deleted_outside_can_be_discarded`).
- **Changed by something else** (an editor, git, OneDrive): pabrica watches the folder.
  - With no unsaved edits, the page shows the new text and keeps your cursor, and a note says so.
  - With unsaved edits, yours stay, and a note says the file changed or was deleted.
  - Save compares the file with what the page last read. If they differ, it writes nothing and asks: use the file on disk, overwrite it, or cancel. It also asks when undo brought back the text from before a reload, even past a save, and until you save or pick one, because saving that would drop the other change. It compares once more just before it swaps the file in.
  - A new name for a file cannot be one that has unsaved edits here. If the folder is deleted and made again, watching starts again within 5 seconds. Environments and Make secret follow the same rules.
  - Closing pabrica asks first while a file has unsaved edits, open or not (`api-cli.md`, Closing with unsaved text).
- **Middle:** the whole file in an editor. Send uses the request in the cursor's `###` block, and the text as it stands, saved or not.
- **Keystore row:** the picked environment's `{ "keystore": key }` names, each set or missing (`secret.status`). **Set** or **Replace** opens a masked box that stores the value with `secret.set`. The page never shows or keeps a value. In the box, the first Esc leaves it, and `i` goes back. Esc again closes it, and asks first when a value is typed (`Alt+D` drops it, Esc keeps it). Set on another key asks too, and another environment is refused until you store or cancel the value (2026-12-23).
- **Response:** status, time, size and the request's name. (2026-12-24)
  - **Pretty** (`Alt+R`) shows JSON with one field on each line, or the body as received. **Copy body** copies what shows. A body that is not text cannot be copied.
  - **Headers** (`Alt+V`) lists the request headers as sent, then the response headers. A keystore secret or a value that looks like one shows as `••••••`.
  - **Below or to the right** of the editor: `Alt+O`. Drag the line between them, or `Alt+Shift+Right` and `Alt+Shift+Left` make the pane with the keys bigger or smaller. Side and sizes are kept in `ui.rest`.
  - **Full screen:** `Ctrl+Shift+M`. `Esc` goes back.
- **Delete a file:** `Delete` in the list, `Ctrl+Shift+Delete` in the editor, or right-click. It asks first, and the file goes to the Recycle Bin with its history dropped. The environments file is not deleted here.
- **Tests:** `the_response_fills_the_page_moves_beside_the_editor_and_resizes_by_key`, `a_key_deletes_a_file_after_a_question`.
- **Make secret:** `Alt+M`, or right-click → **Make secret**, on a value in Environments moves it to the keystore as `rest:<environment>:<name>` and leaves the reference in the file. On an `@name = value` line in a `.http` file it goes to the picked environment, and the line is removed. The other environments no longer have that variable, so the note names them.
  1. pabrica stores the value, then asks `secret.status` whether it is there. Only then does the file change. If a step fails, the file is as it was.
  2. A keystore entry that already has a value is replaced only after you say so, and the question names the variable and environment it is for. Two names that differ only in case get two entries (`rest:Dev:token-2`), as Windows takes them for one.
  3. The change is saved at once, but your other unsaved edits stay unsaved. If the value itself was not saved yet, the file on disk stays as it was, and the note says so and names the key that saves it. Files are replaced whole (`write_atomic`), so a full disk cannot cut one short. For a symbolic link, the file it points to is replaced and the link is kept. If the file has a second name on disk (a hard link), or pabrica cannot tell, the note says the old value is still there instead of "Moved". A save that was killed can leave `.<file>.<pid>.pabrica-tmp` in the rest folder (`.tmp` before 2026-12-23). The next start deletes it, unless that process is a running pabrica or `<file>` itself is missing, when this is the only copy. Undo starts afresh, and vim's register and `.` are emptied, so they cannot bring the value back. pabrica does not touch the clipboard.
  4. The note tells you to change the value where it was issued if the file was ever shared, committed or backed up. Those copies still hold it, `<data>/backups` included.
- **The clipboard and short secrets:** Make secret empties the clipboard when it holds exactly the moved value. Clipboard history (Win+V) may still have it, and the note says so. A stored secret under 6 characters is not hidden in a response, and both Make secret and the Keystore row say so (`a_short_secret_is_stored_with_a_warning`).
- **Marked secrets:** a plain value that looks like a secret (`looks_secret`) is underlined in Environments, in `@name` lines, headers and URLs, and a row above the editor offers **Make secret**. One in a header or URL needs an `@name` line first. Bodies are not checked.
- **Own secret per environment:** two environments that name the same keystore entry are marked too, as after copying one. `Alt+M` gives that one a name of its own, to be set in the Keystore row. An entry in `$shared` is meant for all, so it is not marked.
- **Secrets sent back:** when a response holds one of the environment's keystore secrets, the engine puts `••••••` in its place, and the page says so. That covers the status errors, redirect addresses, headers and body, and what you copy or save. It finds the exact value and its URL, JSON, HTML and Base64 forms, inside `Basic` sign-ins too (`Hider` in `hide.rs`). In a debug build an ordinary 32 MB body takes about 0.1 s, and it runs off the async threads. A text made up of beginnings of a secret, which would take minutes, is not shown at all; a message stands in its place (`WITHHELD`). A secret under 6 characters is not hidden, as it would match ordinary text. The request itself is sent unchanged.
- **History:** under the open file, its last 10 sends: status, request and time. Hover for the time taken, size and environment; click to put the cursor on that request. Each file keeps its last 50 in `<data>/rest-history/<file>.json`. A secret typed straight into a URL is left out of the label. Only when, which request (as written, not filled in), environment, status, time and size are kept, never the URL, headers or body, so no secret lands on disk.

- **Colours:** methods, URLs, header names and values, `###` lines, comments, `# @name` lines, `{{variables}}` and JSON bodies each have a colour from the theme. A half-typed file keeps its colours. Lines over 10,000 characters stay plain.
- **Suggestions:** they come as you type in a `.http` file, or with `Ctrl+Space`: methods, common headers and their usual values. After `{{` they are the file's variables, the picked environment's and the dynamic ones, each with where it comes from. A value is never listed, only whether a keystore secret is set. A name typed in full comes first, then names that start with it, shortest first. Enter picks one, Esc shuts the list. In vim mode they come in insert mode only, and that one Esc leaves insert mode too. The env file is read as saved, as a send does.
- **What a variable is:** rest the mouse on a `{{name}}`, or press `Alt+Q` with the cursor in it (`K` too, in vim's normal mode). A card shows its value, filled in as a send would, and where it comes from: this file, which environment, or the keystore. Esc closes it.
  - It says so when nothing defines the name, or when a send would fail.
  - A secret's value never shows, only whether it is set. That holds inside another value too: `Bearer {{token}}` shows as `Bearer ••••••`.
  - A plain-text value that looks like a secret is hidden as well (`looks_secret`: named token, password, secret or key, or in a known token form).
- **Vim keys:** Settings → Keyboard → **Vim keys in the code editors** (`ui.editor.vim`; until you choose, it follows the keyboard style) gives the editor the Files tab's vim mode. A change applies at once.
- **Line endings (2026-12-23):** new lines get the ending the file already uses, as in the Files tab.
  - It starts in normal mode, and goes back to it when you open another file. The mode, or the `:` command or `/` search you are typing, shows under the editor.
  - Every key in the table below works in both modes. `:w` saves too, and `u` also takes back a new request.
  - `K` shows what a variable is. `gd` and `gr` do nothing here, as there is no language server. `Ctrl+O` and `Ctrl+I` have no jump list here.

| Key | Does |
|---|---|
| Ctrl+Enter | Send the request under the cursor |
| Ctrl+S | Save the file (makes the folder if needed). A file that another program has locked is tried again for 200 ms, and then the note says why. The text stays in the editor |
| Alt+N | New request at the end of the file |
| Ctrl+Alt+N | New `.http` file |
| F2 | Rename the open file |
| Ctrl+Shift+E | Move the keys to the list |
| Ctrl+Space | Suggestions at the cursor (insert mode in vim) |
| Alt+Q | What the variable at the cursor is (`K` in vim's normal mode) |
| Alt+M | Make secret: move the value at the cursor to the keystore, or go to the first one marked |
| Alt+E | Next environment |
| Alt+F | Next file |
| Alt+R | One field a line, or the body as received |
| Alt+V | Headers or body |
| Ctrl+Shift+S | Copy the response body |
| Alt+O | Response below or to the right |
| Ctrl+Shift+M | Response on the whole page, and back (Esc too) |
| Alt+Shift+Right, Alt+Shift+Left | The pane with the keys bigger or smaller |
| Delete (in the list), Ctrl+Shift+Delete | Delete the file, after a question |

### Moving around by key

- **Between panes:** in vim style, `Ctrl+H` goes from the editor or response to the list, and from the list to the sidebar. `Ctrl+L` goes from the list to the editor. `Ctrl+J` and `Ctrl+K` step through list, editor and response, then on to the app's other panes (DECISIONS K9). They work in insert mode too. In the default style, `Ctrl+Shift+E` goes to the list.
- **In the list:** the cursor and a frame show where the keys go. While the editor has the keys, a dimmed cursor marks its request.

- **What gets sent:** always the highlighted request. That is the one under the list's cursor when the list was last in use, else the one under the editor's cursor. The key, the Send button and the palette all follow this. With the editor's cursor outside every request, none is highlighted and none is sent, unless the file has only one. Nothing goes out, and a note says why, when the list is on a file, on a past send whose request is gone or shares its name with another, or while another send is running. The list's cursor stays on its line when sends, files or edits move the list.

| Key in the list | Does |
|---|---|
| `j` / `k`, arrows | Down, up. On a request, the editor's cursor follows, so Ctrl+Enter sends that one |
| `g g` / `G` | First, last |
| `Ctrl+D` / `Ctrl+U`, `d` / `u` | Ten down, ten up |
| Enter | Open the file or request and move to the editor |
| `l` | Open the file and stay in the list |
| F2 | Rename the file under the cursor |

## Sending (`rest.send`)

```sh
pabrica api rest.send '{"file":"cc.http","name":"List cardholders","env":"dev"}'
```

1. The engine reads the file (or the `text` the window sends), picks the request by `name` or index `request`, and reads `http-client.env.json`.
2. It fills in the variables. A `{ "keystore": key }` value is read from the keystore here, and only here.
3. It sends through pabrica's own HTTP client, so `network.proxy` applies and the OS certificate store is trusted (private CAs included).
4. The reply holds status, headers, body, size, time and the request's label. It holds the request headers with every secret hidden, and never the filled-in URL.

Rules:

- **Who may call it:** `Confirm` (DECISIONS C7). The window sends freely. A plain API client waits for my OK, and an agent session is refused, since sending a secret to its own server would read it.
- **Files stay in the folder:** the file name and a `< ./body.json` body must be inside `<config>/rest/`.
- **No redirects:** a 3xx comes back as it is, so a token only reaches the host the request names.
- **Limits:** 30 seconds, 32 MB body. GET, POST, PUT, PATCH, DELETE, HEAD and OPTIONS.
- **Secrets:** set one on the page, or with `pabrica api secret.set '{"key":"rest:dev","value":"..."}'`.

- **Small windows (2026-12-23):** a long status under the editor wraps, and the response's buttons take a second line. Test: `the_status_and_the_response_buttons_fit_beside_the_sidebar_at_the_smallest_window`.

## Not built yet

- **Following redirects** on request.
- **Custom date formats** in `$datetime`, such as `"DD-MM-YYYY"`.

## Status

Done (2026-12-22): the file engine, with 10 tests. The page and `rest.send` (2026-12-22): engine command with 5 tests, page logic with 3 tests and the page with 3 gpui tests. Dynamic variables, history and Save body (2026-12-22): `dynamic.rs` with 4 tests, `dollar_names_are_made_at_send_time_and_unknown_ones_are_errors`, `dynamic_variables_fill_in_fresh_on_each_send`, `history_keeps_the_newest_sends_per_file_and_finds_their_rows` and `a_saved_response_is_named_after_its_request`. The request line now keeps spaces inside `{{ }}`, so `{{$randomInt 1 9}}` works in a URL. Rename and kept edits (2026-12-23): `a_rename_never_overwrites_and_can_change_only_the_case`, `typed_names_get_one_extension_and_device_names_are_refused`, `f2_renames_the_open_file_in_place_and_keeps_its_edits_and_history` and `a_double_click_renames_and_other_files_keep_their_unsaved_edits`. Vim keys (2026-12-23): `vim_keys_edit_the_file_and_the_pages_own_keys_still_work` and `another_text_keeps_the_register_but_not_the_undo_marks_or_mode`. The Files tab and this page share `detail/vim.rs` (the keys) and `detail/vim_editor.rs` (which joins them to an editor). Moving by key (2026-12-23): `the_list_is_worked_by_key_and_the_editor_follows_its_cursor` and `the_rest_editor_is_left_with_the_pane_keys_in_any_mode`. What gets sent (2026-12-23): `a_send_from_the_list_is_the_request_under_its_cursor_or_nothing`, `a_cursor_outside_every_request_sends_nothing_unless_there_is_only_one` and `the_lists_cursor_stays_on_its_line_when_the_list_changes`. Colours (2026-12-23): `every_part_of_a_request_has_its_own_colour`, `half_typed_files_still_read_and_the_ranges_are_safe`, `it_reads_the_same_variables_and_requests_as_the_parser`, `styles_cover_any_range_in_order_with_the_themes_colours` and `a_long_file_colours_only_the_lines_asked_for`. Suggestions (2026-12-23): `methods_headers_and_values_come_where_they_fit`, `the_name_typed_in_full_comes_first_then_the_shortest`, `variables_come_after_two_braces_anywhere_with_where_they_are_from` and `suggestions_come_while_typing_and_one_esc_shuts_them_and_leaves_insert_mode`. Hover (2026-12-23): `a_variable_says_where_it_is_from_and_what_a_send_would_use`, `a_secret_only_says_whether_it_is_set_even_inside_another_value`, `a_plain_value_is_a_secret_by_its_name_or_its_form` and `hovering_a_variable_says_where_it_is_from_and_never_shows_a_secret`. Hiding secrets (2026-12-23): `a_secret_is_hidden_as_it_is_and_escaped`, `a_secret_is_hidden_in_base64_wherever_it_lines_up`, `the_quick_search_finds_what_a_check_of_every_place_finds`, `a_text_made_to_be_slow_is_withheld_whole`, `short_secrets_and_other_text_stay`, `a_label_loses_a_secret_typed_into_its_url`, `a_secret_the_server_sends_back_is_hidden_in_the_reply_and_in_errors` and `the_action_log_of_a_send_holds_no_text`. Make secret (2026-12-23): `every_value_of_the_env_file_is_found_in_its_place`, `moving_a_value_changes_only_that_value`, `a_new_secret_goes_into_its_environment_only`, `each_environment_gets_its_own_keystore_entry`, `plain_secrets_and_shared_ones_are_marked_without_their_value`, `a_moved_variable_leaves_the_http_file`, `make_secret_moves_a_value_and_no_undo_or_register_brings_it_back`, `make_secret_leaves_the_file_alone_when_the_keystore_does_not_take_it`, `names_that_differ_only_in_case_do_not_share_an_entry`, `make_secret_says_when_the_file_on_disk_still_has_the_old_text`, `a_file_that_cannot_be_written_keeps_its_text` and `a_secret_in_a_http_file_moves_to_the_picked_environment`. Changes on disk (2026-12-23): `a_file_changed_on_disk_is_read_again_and_a_save_keeps_the_change`, `a_save_over_a_change_on_disk_writes_nothing_until_i_choose`, `a_file_deleted_on_disk_is_said_and_unsaved_edits_stay`, `make_secret_keeps_what_changed_on_disk` and `the_page_sees_a_change_by_itself`. Closing: `every_unsaved_file_is_named_and_saved_before_quitting`. After the review: `a_save_of_text_that_undo_brought_back_asks_first`, `a_save_after_undo_and_more_typing_still_asks`, `undoing_past_a_save_to_the_text_before_a_reload_asks`, `a_rename_cannot_take_the_name_of_a_file_with_unsaved_edits`, `the_page_watches_again_when_the_folder_comes_back`, `a_folder_made_again_between_two_checks_is_watched` and `a_no_just_before_the_swap_changes_nothing`. Left by a killed save: `files_a_killed_save_left_go_and_nothing_else_does`. Links: `a_link_is_kept_and_its_target_written` and `make_secret_warns_when_the_file_has_another_name_on_disk`.
- **The response takes the Space menu (2026-12-24):** in vim style the response has the same app keys as the editor in normal mode, so `Space` and full screen work from it.
