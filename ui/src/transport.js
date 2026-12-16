import { createConnectTransport } from "@connectrpc/connect-web";

// Always use protobuf binary framing: bytes fields are not base64-expanded in JSON,
// so image payloads stay within the server's upload budget.
export function createTransport(baseUrl = "/") {
  return createConnectTransport({
    baseUrl,
    useBinaryFormat: true,
  });
}
