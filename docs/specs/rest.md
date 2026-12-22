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

A broken line is an error naming its line number, such as `line 7: expected a header (Name: value)`.

### How variables fill in

- **File first:** a file variable wins over an environment variable of the same name. The last one written wins.
- **Environment next:** text, numbers and true/false are used as written.
- **Secrets last:** `{ "keystore": "rest:dev" }` is read from the OS keystore only when the request is resolved. A missing entry is an error.
- **Errors:** every unknown name is listed at once. Variables that refer to each other in a loop stop after 10 steps.
- **Not supported yet:** dynamic variables such as `{{$uuid}}` and `{{$timestamp}}`. They show as unknown.

## Decisions

- **Own parser (2026-12-22).** No maintained Rust crate reads `.http` files: `httpfile` 0.1 is a one-release codegen tool, and `dothttp` adds its own scripting language. The format is small, so pabrica reads it itself.
- **Secret references in the env file (2026-12-22).** JetBrains keeps secrets in a second, private env file. pabrica keeps none on disk: `{ "keystore": key }` points at the OS keystore. Other tools show the reference as an object they cannot use, which is safe.
- **The whole file in one editor (2026-12-22).** As in VS Code REST Client and JetBrains, the cursor picks the request to send. Editing one request in its own box would need splicing it back and would hide the file variables.
- **The page reads and writes the folder itself (2026-12-22),** as the DevOps page does with dashboard files. Only sending goes through the engine, because only sending needs secrets.

## The page

Open it with **Alt+P** (Space R in vim style), or **REST** in the sidebar. Settings → General → **REST page** (`features.rest`, on by default) hides it and makes `rest.send` refuse.

- **Where the files are:** `<config>/rest/`, such as `~/.config/pabrica/rest/`. The page shows the path at the top, and you can select and copy it.
- **Left:** each `.http` file, the requests of the open one, then **Environments** (`http-client.env.json`). Clicking a request puts the cursor on it.
- **Middle:** the whole file in an editor. Send uses the request in the cursor's `###` block, and the text as it stands, saved or not.
- **Keystore row:** the picked environment's `{ "keystore": key }` names, each set or missing (`secret.status`). **Set** or **Replace** opens a masked box that stores the value with `secret.set`. The page never shows or keeps a value.
- **Bottom:** status, time, size and the request's name. The body is pretty JSON with colours; **Raw** shows it as sent. **Headers** lists the response headers.

| Key | Does |
|---|---|
| Ctrl+Enter | Send the request under the cursor |
| Ctrl+S | Save the file (makes the folder if needed) |
| Alt+N | New request at the end of the file |
| Ctrl+Alt+N | New `.http` file |
| Alt+E | Next environment |
| Alt+F | Next file |
| Alt+R | Raw body on or off |
| Alt+V | Headers or body |

## Sending (`rest.send`)

```sh
pabrica api rest.send '{"file":"cc.http","name":"List cardholders","env":"dev"}'
```

1. The engine reads the file (or the `text` the window sends), picks the request by `name` or index `request`, and reads `http-client.env.json`.
2. It fills in the variables. A `{ "keystore": key }` value is read from the keystore here, and only here.
3. It sends through pabrica's own HTTP client, so `network.proxy` applies and the OS certificate store is trusted (private CAs included).
4. The reply holds status, headers, body, size, time and the request's label. It never holds the filled-in URL or headers.

Rules:

- **Who may call it:** `Confirm` (DECISIONS C7). The window sends freely. A plain API client waits for my OK, and an agent session is refused, since sending a secret to its own server would read it.
- **Files stay in the folder:** the file name and a `< ./body.json` body must be inside `<config>/rest/`.
- **No redirects:** a 3xx comes back as it is, so a token only reaches the host the request names.
- **Limits:** 30 seconds, 32 MB body. GET, POST, PUT, PATCH, DELETE, HEAD and OPTIONS.
- **Secrets:** set one on the page, or with `pabrica api secret.set '{"key":"rest:dev","value":"..."}'`.

## Not built yet

- **Dynamic variables** such as `{{$uuid}}`, and saving responses.
- **Request history** and following redirects on request.

## Status

Done (2026-12-22): the file engine, with 10 tests. The page and `rest.send` (2026-12-22): engine command with 5 tests, page logic with 3 tests and the page with 3 gpui tests.
