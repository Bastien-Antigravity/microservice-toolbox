#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Safely load, repair, and migrate MCP server configuration files
for Antigravity-IDE and gemini-cli.

DATA FLOW:
1. Read JSON config file (e.g., ~/.gemini/settings.json).
2. Detect and repair corruption (trailing commas, broken mcpServers blocks).
3. Migrate obsidian_rag entries from stdio to SSE transport.
4. Write back repaired/migrated configuration.

KEY PARAMETERS:
- filepath: Path to the JSON configuration file.
- label: Human-readable label for log messages.
- mcp_url: SSE endpoint URL for obsidian_rag migration.
"""

from json import JSONDecodeError as jsonDecodeError, dump as jsonDump, loads as jsonLoads
from os.path import (
    basename as osPathBasename,
    dirname as osPathDirname,
    isdir as osPathIsDir,
)
from re import compile as reCompile, search as reSearch, sub as reSub
from sys import stderr as sysStderr

# -----------------------------------------------------------------------------------------------


def safe_load_and_repair_json(filepath: str, label: str, mcp_url=None) -> dict:
    """
    Safely load a JSON file. If it is corrupted (invalid syntax), attempt to repair
    it non-destructively (e.g. by fixing mcpServers blocks and trailing commas)
    to avoid wiping custom user preferences (like files.exclude).
    Also migrates any obsidian_rag stdio command configuration to SSE URL.
    """
    try:
        with open(filepath, "r", encoding="utf-8") as f:
            content = f.read()
    except FileNotFoundError:
        if mcp_url:
            parent_dir = osPathDirname(filepath)
            if parent_dir and osPathIsDir(parent_dir):
                initial_data = {
                    "mcpServers": {
                        "obsidian_rag": {
                            "url": mcp_url,
                            "serverURL": mcp_url
                        }
                    }
                }
                try:
                    with open(filepath, "w", encoding="utf-8") as f:
                        jsonDump(initial_data, f, indent=2, ensure_ascii=False)
                    sysStderr.write(f"mcp_ai_config : Initialized new MCP configuration at {label}\n")
                    return initial_data
                except OSError as init_err:
                    sysStderr.write(f"mcp_ai_config : Failed to initialize {label}: {init_err}\n")
        return {}
    except OSError as e:
        sysStderr.write(f"mcp_ai_config : Error reading {label}: {e}\n")
        return {}

    data = None
    repaired = False

    # 1. Try strict JSON parse first
    try:
        data = jsonLoads(content)
    except jsonDecodeError as parse_err:
        sysStderr.write(f"mcp_ai_config : Strict JSON parse failed for {label}: {parse_err}\n")

    if data is None:
        sysStderr.write(f"mcp_ai_config : Corruption detected in {label}. Attempting non-destructive repair...\n")
        repaired = True

        # 2. Save raw corrupted file as backup for user troubleshooting
        try:
            bak_err_path = filepath + ".err"
            with open(bak_err_path, "w", encoding="utf-8") as f:
                f.write(content)
            sysStderr.write(f"mcp_ai_config : Saved raw corrupted file to {osPathBasename(bak_err_path)}\n")
        except OSError as bak_err:
            sysStderr.write(f"mcp_ai_config : Could not write backup for {label}: {bak_err}\n")

        # 3. Clean up the known source of corruption: the mcpServers key.
        cleaned = content
        try:
            pattern = reCompile(r'"mcpServers"\s*:\s*')
            match = pattern.search(cleaned)
            if match:
                start_idx = match.end()
                # Find first non-whitespace character after match.end()
                first_char_match = reSearch(r"\S", cleaned[start_idx:])
                if first_char_match and first_char_match.group(0) == "{":
                    brace_start = start_idx + first_char_match.start()
                    brace_count = 0
                    in_string = False
                    escape = False
                    for i in range(brace_start, len(cleaned)):
                        char = cleaned[i]
                        if escape:
                            escape = False
                            continue
                        if char == "\\":
                            escape = True
                            continue
                        if char == '"':
                            in_string = not in_string
                            continue
                        if not in_string:
                            if char == "{":
                                brace_count += 1
                            elif char == "}":
                                brace_count -= 1
                                if brace_count == 0:
                                    cleaned = cleaned[:match.start()] + '"mcpServers": {}' + cleaned[i + 1:]
                                    break
                else:
                    # Fallback to replacing standard non-brace patterns
                    cleaned = reSub(r'"mcpServers"\s*:\s*[a-zA-Z0-9_{}]+', '"mcpServers": {}', cleaned)
        except Exception as clean_err:
            sysStderr.write(f"mcp_ai_config : Regex sanitization notice for {label}: {clean_err}\n")

        # 4. Clean up trailing commas
        cleaned = reSub(r',\s*([}\]])', r'\1', cleaned)

        # 5. Try parsing the cleaned content
        try:
            data = jsonLoads(cleaned)
            sysStderr.write(f"mcp_ai_config : Successfully repaired {label} non-destructively.\n")
        except jsonDecodeError as e_repair:
            sysStderr.write(f"mcp_ai_config : Non-destructive repair failed for {label}: {e_repair}\n")

        # 6. Fallback: try to extract and preserve files.exclude if present
        if data is None:
            try:
                match = reSearch(r'"files\.exclude"\s*:\s*(\{[^{}]*\})', content)
                if match:
                    exclude_str = match.group(1)
                    exclude_str = reSub(r',\s*([}\]])', r'\1', exclude_str)
                    exclude_dict = jsonLoads(exclude_str)
                    sysStderr.write(f"mcp_ai_config : Recovered files.exclude from corrupted {label}.\n")
                    data = {
                        "files.exclude": exclude_dict,
                        "mcpServers": {}
                    }
            except (jsonDecodeError, ValueError) as exc_err:
                sysStderr.write(f"mcp_ai_config : Could not recover files.exclude for {label}: {exc_err}\n")

    if data is None:
        sysStderr.write(f"mcp_ai_config : Reverting to clean default for {label}.\n")
        data = {}
        repaired = True

    # 7. Migrate or initialize obsidian_rag configuration to SSE mode
    dirty = repaired
    if mcp_url:
        if "mcpServers" not in data or not isinstance(data["mcpServers"], dict):
            data["mcpServers"] = {}
            dirty = True

        mcp_servers = data["mcpServers"]
        obsidian_rag = mcp_servers.get("obsidian_rag", {})
        if not isinstance(obsidian_rag, dict):
            obsidian_rag = {}

        # Check if we need to update
        if (obsidian_rag.get("url") != mcp_url or
            obsidian_rag.get("serverURL") != mcp_url or
            "command" in obsidian_rag or
            "args" in obsidian_rag or
            "env" in obsidian_rag):
            obsidian_rag.pop("command", None)
            obsidian_rag.pop("args", None)
            obsidian_rag.pop("env", None)
            obsidian_rag["url"] = mcp_url
            obsidian_rag["serverURL"] = mcp_url
            mcp_servers["obsidian_rag"] = obsidian_rag
            dirty = True

    # 8. Write back if repaired or migrated
    if dirty:
        try:
            with open(filepath, "w", encoding="utf-8") as f:
                jsonDump(data, f, indent=2, ensure_ascii=False)
            sysStderr.write(f"mcp_ai_config : Wrote updated and repaired configuration to {label}\n")
        except OSError as write_err:
            sysStderr.write(f"mcp_ai_config : Could not write repaired configuration to {label}: {write_err}\n")

    return data
