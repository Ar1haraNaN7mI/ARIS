import { describe, expect, it } from "vitest";
import { modelChoices } from "./modelChoices";
import type { ModelProfile } from "./teamTypes";

const primary:ModelProfile = {
  id:"gpt", family:"gpt", model:"gpt-demo", name:"gpt-demo", base_url:"https://gateway.example/v1",
  api_key_env:"ARIS_KEY_" + "A".repeat(32), protocol:"responses",
};
const stable = {...primary, id:"kei-gpt-0123456789abcdef"};

describe("KEI import choices", () => {
  it("keeps the bound ID without duplicating a family shortcut", () => {
    const catalog = [primary,stable];
    expect(modelChoices(catalog)).toEqual([primary]);
    expect(modelChoices(catalog,stable.id)).toEqual([stable]);
    expect(modelChoices(catalog,primary.id)).toEqual([primary]);
    expect(catalog).toHaveLength(2);
  });

  it("never drops a distinct route, model, manually configured profile or tuning", () => {
    for(const change of [{id:"editor"},{temperature:0.25},{name:"编辑"},{model:"gpt-other"},
      {base_url:"https://other.example/v1"},{api_key_env:"CUSTOM_KEY"},{thinking:true}]) {
      const catalog=[primary,{...stable,...change}];
      expect(modelChoices(catalog)).toEqual(catalog);
    }
  });
});
