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

## Not built yet

- **The page:** the sidebar menu, the collection tree, the request editor and the response view.
- **Sending:** through the app's own HTTP client, so `network.proxy` applies, with status, headers, timing and a pretty body.
- **Dynamic variables** and saving responses.

## Status

Done (2026-12-22): the file engine, with 9 tests.
