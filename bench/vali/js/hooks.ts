type Issue = { path: []; code: string; parameters: {}; message: string };

export const free = (value: string): Issue[] | null =>
  value === "admin" ? [{ path: [], code: "reserved", parameters: {}, message: "a reserved name" }] : null;

export const ordered = (value: { start: number; end: number }): Issue[] | null =>
  value.start >= value.end ? [{ path: [], code: "order", parameters: {}, message: "start < end" }] : null;

export const few = (value: string[]): Issue[] | null =>
  value.length > 9 ? [{ path: [], code: "count", parameters: {}, message: "too many tags" }] : null;
