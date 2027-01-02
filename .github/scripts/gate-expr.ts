// A small evaluator for the GitHub Actions expressions the approval gates use
// (`if:` conditions and `with:` inputs), so tests can run the real expressions
// over a matrix of contexts rather than match their text. It covers what those
// gates need: string, number, boolean and null literals, context lookups with
// `.*` filters, `!`, comparisons, `&&`, `||`, parentheses, and the functions
// startsWith, contains, join, format, fromJson, success, always, failure and
// cancelled.
// Anything else throws, so a gate that grows beyond it fails its test loudly.

type Value = string | number | boolean | null | Value[] | { [key: string]: Value };
export type Context = Record<string, Value>;

type Token = { kind: "str" | "num" | "name" | "op"; text: string };

function tokenize(source: string): Token[] {
  const tokens: Token[] = [];
  let i = 0;
  while (i < source.length) {
    const c = source[i];
    if (/\s/.test(c)) i++;
    else if (c === "'") {
      let text = "";
      i++;
      for (;;) {
        if (i >= source.length) throw new Error(`unterminated string in ${source}`);
        if (source[i] === "'") {
          if (source[i + 1] === "'") {
            text += "'";
            i += 2;
            continue;
          }
          i++;
          break;
        }
        text += source[i++];
      }
      tokens.push({ kind: "str", text });
    } else if (/[0-9]/.test(c)) {
      const m = /^[0-9]+(?:\.[0-9]+)?/.exec(source.slice(i))!;
      tokens.push({ kind: "num", text: m[0] });
      i += m[0].length;
    } else if (/[A-Za-z_]/.test(c)) {
      const m = /^[A-Za-z_][A-Za-z0-9_-]*/.exec(source.slice(i))!;
      tokens.push({ kind: "name", text: m[0] });
      i += m[0].length;
    } else {
      const two = source.slice(i, i + 2);
      if (["==", "!=", "<=", ">=", "&&", "||"].includes(two)) {
        tokens.push({ kind: "op", text: two });
        i += 2;
      } else if ("!<>().,*[]".includes(c)) {
        tokens.push({ kind: "op", text: c });
        i++;
      } else throw new Error(`unexpected ${c} in ${source}`);
    }
  }
  return tokens;
}

const truthy = (v: Value) => !(v === null || v === false || v === 0 || v === "" || (typeof v === "number" && Number.isNaN(v)));

const toNumber = (v: Value): number => {
  if (v === null) return 0;
  if (typeof v === "boolean") return v ? 1 : 0;
  if (typeof v === "number") return v;
  if (typeof v === "string") return v.trim() === "" ? 0 : Number(v);
  return Number.NaN;
};

const loose = (a: Value, b: Value) => {
  if (typeof a === "string" && typeof b === "string") return a.toLowerCase() === b.toLowerCase();
  if (typeof a === typeof b && (a === null || typeof a !== "object")) return a === b;
  if (typeof a === "object" && a !== null) return a === b;
  if (typeof b === "object" && b !== null) return false;
  return toNumber(a) === toNumber(b);
};

const asString = (v: Value) => (v === null ? "" : Array.isArray(v) || typeof v === "object" ? JSON.stringify(v) : String(v));

export function evaluate(expression: string, context: Context, status: { cancelled?: boolean; failed?: boolean } = {}): Value {
  const source = expression.trim().replace(/^\$\{\{\s*([\s\S]*?)\s*\}\}$/, "$1");
  const tokens = tokenize(source);
  let at = 0;
  const peek = () => tokens[at];
  const take = (text?: string) => {
    const token = tokens[at++];
    if (!token || (text !== undefined && token.text !== text)) throw new Error(`expected ${text ?? "a token"} in ${source}`);
    return token;
  };
  const isOp = (text: string) => peek()?.kind === "op" && peek().text === text;

  const lookup = (value: Value | undefined, key: string): Value => {
    if (value === undefined || value === null || typeof value !== "object" || Array.isArray(value)) return null;
    return value[key] ?? null;
  };
  // Reads a key of one value, or of every item of a filtered list.
  const read = (value: Value, key: string, filtered: boolean): Value =>
    filtered && Array.isArray(value) ? value.map((item) => lookup(item, key)) : lookup(value, key);

  const callFunction = (name: string, args: Value[]): Value => {
    switch (name) {
      case "success": return !status.cancelled && !status.failed;
      case "always": return true;
      case "cancelled": return status.cancelled === true;
      case "failure": return status.failed === true;
      case "startsWith": return asString(args[0]).toLowerCase().startsWith(asString(args[1]).toLowerCase());
      case "contains":
        return Array.isArray(args[0])
          ? args[0].some((item) => loose(item, args[1]))
          : asString(args[0]).toLowerCase().includes(asString(args[1]).toLowerCase());
      case "join": return (Array.isArray(args[0]) ? args[0] : [args[0]]).map(asString).join(args[1] === undefined ? "," : asString(args[1]));
      case "fromJson": return JSON.parse(asString(args[0]));
      case "format": return asString(args[0]).replace(/\{(\d+)\}/g, (_, n) => asString(args[Number(n) + 1]));
      default: throw new Error(`unsupported function ${name}`);
    }
  };

  const primary = (): Value => {
    const token = take();
    if (token.kind === "str") return token.text;
    if (token.kind === "num") return Number(token.text);
    if (token.kind === "op" && token.text === "(") {
      const inner = or();
      take(")");
      return inner;
    }
    if (token.kind !== "name") throw new Error(`unexpected ${token.text} in ${source}`);
    if (token.text === "true") return true;
    if (token.text === "false") return false;
    if (token.text === "null") return null;
    let current: Value;
    if (isOp("(")) {
      take("(");
      const args: Value[] = [];
      while (!isOp(")")) {
        args.push(or());
        if (isOp(",")) take(",");
      }
      take(")");
      current = callFunction(token.text, args);
    } else current = lookup(context, token.text);
    // A context or a function's result, read through `.name`, `['name']` and `.*` filters.
    let filtered = false;
    while (isOp(".") || isOp("[")) {
      if (isOp("[")) {
        take("[");
        const key = asString(or());
        take("]");
        current = read(current, key, filtered);
        continue;
      }
      take(".");
      if (isOp("*")) {
        take("*");
        // An object filters to its values, an array stays as it is.
        const list: Value[] = Array.isArray(current) ? current : current && typeof current === "object" ? Object.values(current) : [];
        current = list;
        filtered = true;
        continue;
      }
      const key = take().text;
      current = read(current, key, filtered);
    }
    return current;
  };

  const not = (): Value => {
    if (isOp("!")) {
      take("!");
      return !truthy(not());
    }
    return primary();
  };

  const relation = (): Value => {
    let left = not();
    while (isOp("<") || isOp(">") || isOp("<=") || isOp(">=")) {
      const op = take().text;
      const right = not();
      const [a, b] = [toNumber(left), toNumber(right)];
      left = op === "<" ? a < b : op === ">" ? a > b : op === "<=" ? a <= b : a >= b;
    }
    return left;
  };

  const equality = (): Value => {
    let left = relation();
    while (isOp("==") || isOp("!=")) {
      const op = take().text;
      const right = relation();
      left = op === "==" ? loose(left, right) : !loose(left, right);
    }
    return left;
  };

  const and = (): Value => {
    let left = equality();
    while (isOp("&&")) {
      take("&&");
      const right = equality();
      left = truthy(left) ? right : left;
    }
    return left;
  };

  const or = (): Value => {
    let left = and();
    while (isOp("||")) {
      take("||");
      const right = and();
      left = truthy(left) ? left : right;
    }
    return left;
  };

  const result = or();
  if (at !== tokens.length) throw new Error(`trailing ${tokens[at].text} in ${source}`);
  return result;
}

// Whether an `if:` condition lets a job run: the expression, true or not.
export const runs = (condition: unknown, context: Context, status: { cancelled?: boolean; failed?: boolean } = {}) =>
  truthy(evaluate(String(condition), context, status));
