import { describe, expect, it } from "vitest";
import { commonKind, dropInfo, extOf } from "./fileKinds";

describe("fileKinds", () => {
  it("reads extensions from Unix and Windows paths", () => {
    expect(extOf("/Users/a/Photo.JPG")).toBe("jpg");
    expect(extOf("C:\\Docs\\report.final.docx")).toBe("docx");
    expect(extOf("/tmp/.hidden")).toBe("");
    expect(extOf("/tmp/folder")).toBe("");
  });

  it("finds a single shared kind, else null", () => {
    expect(commonKind(["/a.jpg", "/b.HEIC"])).toBe("photo");
    expect(commonKind(["/a.mp3"])).toBe("music");
    expect(commonKind(["/a.jpg", "/b.mp4"])).toBeNull();
    expect(commonKind(["/a.pdf"])).toBeNull();
    expect(commonKind([])).toBeNull();
  });

  it("counts a folder as the files inside it", () => {
    expect(dropInfo(["/Photos"], { folders: 1, files: 12, exts: ["heic", "jpg"] })).toEqual({ count: 12, kind: "photo" });
    expect(dropInfo(["/Mixed"], { folders: 1, files: 3, exts: ["jpg", "mp4"] })).toEqual({ count: 3, kind: null });
    expect(dropInfo(["/a.jpg"], { folders: 0, files: 0, exts: [] })).toEqual({ count: 1, kind: "photo" });
    expect(dropInfo(["/a.jpg", "/b.jpg"], null)).toEqual({ count: 2, kind: "photo" });
  });
});
