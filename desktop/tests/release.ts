import crypto from "node:crypto";
import { supportsMlDsa87 } from "../src/main/updater.ts";

export function sha256(data: string | Buffer): string {
  return crypto.createHash("sha256").update(data).digest("hex");
}

export function makeTestReleaseKeys() {
  const ec = crypto.generateKeyPairSync("ec", { namedCurve: "secp384r1" });
  const ecSpki = ec.publicKey.export({ type: "spki", format: "der" });
  const p384Raw = ecSpki.subarray(ecSpki.length - 97);

  let mldsaRaw: Buffer;
  let signPq: (payload: Buffer) => Buffer;
  if (supportsMlDsa87()) {
    const pq = crypto.generateKeyPairSync("ml-dsa-87" as never);
    const pqSpki = pq.publicKey.export({ type: "spki", format: "der" });
    mldsaRaw = pqSpki.subarray(pqSpki.length - 2592);
    signPq = (payload) => crypto.sign(null, payload, pq.privateKey);
  } else {
    mldsaRaw = Buffer.alloc(2592, 7);
    signPq = () => Buffer.alloc(4627, 9);
  }

  const pubKeyJson = JSON.stringify({
    version: 1,
    mldsa87: mldsaRaw.toString("base64"),
    p384: p384Raw.toString("base64"),
  });

  const sign = (sumsBytes: Buffer): Buffer => {
    const payload = Buffer.concat([
      Buffer.from("corra-release-v1\n", "utf8"),
      sumsBytes,
    ]);
    const p384Sig = crypto.sign("sha384", payload, ec.privateKey);
    const pqSig = signPq(payload);
    return Buffer.from(
      JSON.stringify({
        version: 1,
        mldsa87: pqSig.toString("base64"),
        p384: p384Sig.toString("base64"),
      }),
      "utf8",
    );
  };

  return { pubKeyJson, sign };
}
