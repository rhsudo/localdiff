import { createConnectTransport } from "@connectrpc/connect-web";

export const AUTH_TOKEN_KEY = "localdiff:token";

function readAuthToken() {
  try {
    return localStorage.getItem(AUTH_TOKEN_KEY) || "";
  } catch {
    return "";
  }
}

// Always use protobuf binary framing: bytes fields are not base64-expanded in JSON,
// so image payloads stay within the server's upload budget.
export function createTransport(baseUrl = "/") {
  return createConnectTransport({
    baseUrl,
    useBinaryFormat: true,
    interceptors: [
      (next) => async (req) => {
        const token = readAuthToken();
        if (token) req.header.set("Authorization", `Bearer ${token}`);
        return next(req);
      },
    ],
  });
}
