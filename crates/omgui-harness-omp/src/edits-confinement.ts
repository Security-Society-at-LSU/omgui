import { realpathSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@oh-my-pi/pi-coding-agent";

// Edits delegation auto-approves write-tier tools. OMP's approval mode treats every file write
// as a workspace write, so this guard resolves each target (including links and junctions) and
// blocks anything that does not land inside the session workspace.

const WRITE_TOOLS: Record<string, true> = {
	write: true, edit: true, apply_patch: true, ast_edit: true, delete: true, str_replace: true,
};

type Args = Record<string, unknown>;

function canonical(path: string): string {
	const absolute = resolve(path);
	const missing: string[] = [];
	let current = absolute;
	for (;;) {
		try {
			const real = realpathSync(current);
			return missing.length === 0 ? real : join(real, ...missing.reverse());
		} catch {
			const parent = dirname(current);
			if (parent === current) return absolute;
			missing.push(basename(current));
			current = parent;
		}
	}
}

function inside(workspace: string, path: string): boolean {
	const rel = relative(workspace, path);
	if (rel === "") return true;
	if (isAbsolute(rel)) return false;
	return rel !== ".." && !rel.startsWith(`..${sep}`) && !rel.startsWith("../");
}

function unquote(value: string): string {
	const trimmed = value.trim();
	if (!trimmed.startsWith('"')) return trimmed;
	try {
		const parsed = JSON.parse(trimmed);
		return typeof parsed === "string" && parsed !== "" ? parsed : trimmed;
	} catch {
		return trimmed;
	}
}

function inputTargets(text: string): { paths: string[]; unknown: boolean } {
	const paths: string[] = [];
	let unknown = false;
	for (const raw of text.split(/\r?\n/)) {
		const line = raw.trimEnd();
		if (line.startsWith("@@:open ")) {
			let value = line.slice(8).trim();
			if (/(?:^|\s)all$/i.test(value)) {
				unknown = true;
				value = value.replace(/\s+all$/i, "").trim();
			}
			if (value) paths.push(unquote(value));
			continue;
		}
		const trimmed = line.trimStart();
		const match = /^\*{3}[ \t]+(?:(?:Add|Update|Delete)[ \t]+File|Edit[ \t]+File|Move[ \t]+to):[ \t]*(.+)$/i.exec(trimmed);
		if (match) {
			const value = match[1].trim();
			if (/(?:^|\s)all$/i.test(value)) unknown = true;
			const path = unquote(value.replace(/\s+all$/i, ""));
			if (path) paths.push(path);
		}
	}
	return { paths, unknown };
}

function targets(tool: string, args: Args): { paths: string[]; unknown: boolean } {
	const paths: string[] = [];
	let unknown = false;
	for (const key of ["path", "file_path", "filePath"]) {
		const value = args[key];
		if (typeof value === "string" && value.trim()) paths.push(value.trim());
	}
	if (Array.isArray(args.paths)) {
		for (const value of args.paths) {
			if (typeof value === "string" && value.trim()) paths.push(value.trim());
		}
	}
	const input = typeof args.input === "string" ? args.input : typeof args._input === "string" ? args._input : undefined;
	if (input !== undefined && (paths.length === 0 || tool === "edit" || tool === "apply_patch")) {
		const parsed = inputTargets(input);
		for (const path of parsed.paths) {
			if (!paths.includes(path)) paths.push(path);
		}
		unknown ||= parsed.unknown;
	}
	return { paths, unknown };
}

function outside(workspace: string, target: string): boolean {
	let path = target.trim();
	if (!path) return true;
	if (/^file:\/\//i.test(path)) {
		try {
			path = decodeURIComponent(new URL(path).pathname).replace(/^\/([A-Za-z]:)/, "$1");
		} catch {
			return true;
		}
	} else if (/^[a-z][a-z0-9+.-]*:\/\//i.test(path)) {
		return true;
	}
	if (path === "~" || path.startsWith("~/") || path.startsWith("~\\")) {
		path = join(homedir(), path.slice(1));
	}
	let base = path;
	if (/[*?[{]/.test(base)) {
		const segments = base.split(/[\\/]+/);
		const glob = segments.findIndex(segment => /[*?[{]/.test(segment));
		base = segments.slice(0, glob).join(sep);
		if (!base && !isAbsolute(path)) base = ".";
		if (!base && isAbsolute(path)) base = sep;
	}
	const absolute = isAbsolute(base) ? base : resolve(workspace, base);
	return !inside(workspace, canonical(absolute));
}

export default function editsConfinement(pi: ExtensionAPI) {
	let workspace = canonical(process.cwd());
	const update = (_event: unknown, ctx: ExtensionContext) => {
		if (typeof ctx?.cwd === "string" && ctx.cwd) workspace = canonical(ctx.cwd);
	};
	pi.on("session_start", update);
	pi.on("session_switch", update);
	pi.on("tool_call", event => {
		if (WRITE_TOOLS[event.toolName] !== true) return;
		const args = event.input !== null && typeof event.input === "object" && !Array.isArray(event.input) ? event.input as Args : {};
		const { paths, unknown } = targets(event.toolName, args);
		if (unknown || paths.length === 0) {
			return { block: true, reason: "OMGUI Edits access could not verify the file write target; only files inside the workspace may be written." };
		}
		for (const target of paths) {
			if (outside(workspace, target)) {
				return { block: true, reason: `OMGUI Edits access only allows writes inside the workspace, and ${target} resolves outside it.` };
			}
		}
	});
}
