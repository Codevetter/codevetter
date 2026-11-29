# CodeVetter

CodeVetter helps agents verify changes with executable tests, an independent
review, and paired performance evidence when it applies. The plugin supplies
verification skills and a local MCP server for inspecting recorded evidence.

Install the [CodeVetter CLI](https://codevetter.com/download) on your Mac and
make sure `codevetter`, `node`, and `python3` are on your PATH. Open your
repository in Claude Code and ask it to run a CodeVetter check on your diff
against a specific acceptance criterion. Review stages require a configured,
authenticated reviewer. Read the receipt for the executed test and any
coverage gaps.
