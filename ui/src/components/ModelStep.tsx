import type { DemoModelOption } from "../api";
import { Card, Switch } from "./common";

export interface CustomModel {
  baseUrl: string;
  model: string;
  apiKey: string;
}

export const PROVIDER_HINTS: { label: string; baseUrl: string }[] = [
  { label: "OpenAI", baseUrl: "https://api.openai.com/v1" },
  { label: "Gemini", baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai" },
  { label: "OpenRouter", baseUrl: "https://openrouter.ai/api/v1" },
];

export function customModelReady(custom: CustomModel): boolean {
  return /^https:\/\/\S+$/.test(custom.baseUrl.trim()) && custom.model.trim() !== "";
}

export interface ModelProps {
  models: DemoModelOption[];
  customAllowed: boolean;
  /** `local`, `api`, or `custom`. */
  choice: string;
  onChoice: (choice: string) => void;
  custom: CustomModel;
  onCustom: (custom: CustomModel) => void;
  verify: boolean;
  onVerify: (verify: boolean) => void;
  disabled: boolean;
}

export function ModelStep(props: ModelProps) {
  const { custom } = props;
  return (
    <Card step={2} title="Model đọc tài liệu">
      <div className="radio-cards" role="radiogroup" aria-label="Model đọc tài liệu">
        {props.models.map((model) => (
          <label key={model.id} className="radio-card">
            <input
              type="radio"
              name="model"
              value={model.id}
              checked={props.choice === model.id}
              disabled={props.disabled}
              onChange={() => props.onChoice(model.id)}
            />
            <span>
              <strong>
                {model.label}
                <span className="tag">{model.kind === "local" ? "GPU Modal" : "API"}</span>
              </strong>
              <small>{model.detail}</small>
            </span>
          </label>
        ))}
        {props.customAllowed ? (
          <label className="radio-card">
            <input
              type="radio"
              name="model"
              value="custom"
              checked={props.choice === "custom"}
              disabled={props.disabled}
              onChange={() => props.onChoice("custom")}
            />
            <span>
              <strong>
                API của bạn<span className="tag">OpenAI-compatible</span>
              </strong>
              <small>Dùng model của OpenAI, Gemini, OpenRouter… bằng khoá API của chính bạn.</small>
            </span>
          </label>
        ) : null}
      </div>

      {props.choice === "custom" ? (
        <div className="custom-grid">
          <div className="chips" aria-label="Điền nhanh địa chỉ API">
            {PROVIDER_HINTS.map((hint) => (
              <button
                key={hint.label}
                type="button"
                className="chip"
                onClick={() => props.onCustom({ ...custom, baseUrl: hint.baseUrl })}
              >
                {hint.label}
              </button>
            ))}
          </div>
          <label className="field">
            <span>Địa chỉ API (base URL)</span>
            <input
              className="input"
              type="url"
              inputMode="url"
              autoComplete="off"
              spellCheck={false}
              placeholder="https://api.openai.com/v1"
              value={custom.baseUrl}
              disabled={props.disabled}
              onChange={(event) => props.onCustom({ ...custom, baseUrl: event.target.value })}
            />
          </label>
          <label className="field">
            <span>Tên model (phải đọc được ảnh)</span>
            <input
              className="input"
              type="text"
              autoComplete="off"
              spellCheck={false}
              placeholder="ví dụ: gpt-4o-mini"
              value={custom.model}
              disabled={props.disabled}
              onChange={(event) => props.onCustom({ ...custom, model: event.target.value })}
            />
          </label>
          <label className="field">
            <span>Khoá API</span>
            <input
              className="input"
              type="password"
              autoComplete="off"
              spellCheck={false}
              placeholder="sk-…"
              value={custom.apiKey}
              disabled={props.disabled}
              onChange={(event) => props.onCustom({ ...custom, apiKey: event.target.value })}
            />
            <span className="hint">
              Khoá chỉ nằm trong trang này và được gửi một lần qua máy chủ demo để gọi nhà cung cấp; không được lưu
              hay ghi log. Nên dùng khoá giới hạn hạn mức, và thu hồi sau khi thử.
            </span>
          </label>
        </div>
      ) : null}

      <Switch
        checked={props.verify}
        onChange={props.onVerify}
        title="Đối chiếu OCR"
        description="Đọc nhanh, rồi kiểm tra tổng tiền, MST, ngày với văn bản OCR. Chỉ đọc lại kỹ khi phát hiện sai lệch."
      />
    </Card>
  );
}
