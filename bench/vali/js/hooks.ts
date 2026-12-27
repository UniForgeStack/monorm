export const free = (value: string): { path: []; code: string; parameters: {}; message: string }[] | null =>
  value === "admin" ? [{ path: [], code: "reserved", parameters: {}, message: "a reserved name" }] : null;
