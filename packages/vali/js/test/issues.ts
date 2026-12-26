import { ValidationError } from "vali";

/** The path and the code of each issue that a call gives. */
export const issues = (run: () => unknown): [string, string][] => {
  try {
    run();
  } catch (error) {
    if (!(error instanceof ValidationError)) throw error;
    return error.issues.map(({ path, code }) => [path.join("."), code]);
  }
  throw new Error("the call gave no issue");
};
