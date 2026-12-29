import type { TextareaHTMLAttributes } from "react";
import { composerMirrorText } from "../lib/composerGrow";

interface Props extends Omit<TextareaHTMLAttributes<HTMLTextAreaElement>, "value" | "rows"> {
  readonly value: string;
}

/**
 * A message box that grows and shrinks with its text. A hidden copy of the text shares one grid cell
 * with the text box, so the browser sizes both in its normal layout pass and no script ever measures
 * the box; see `.composer-grow` in console.css.
 */
export function AutoGrowTextarea({ value, ...rest }: Props) {
  return (
    <div className="composer-grow">
      <textarea rows={1} value={value} {...rest} />
      <div className="composer-grow-mirror" aria-hidden="true">
        {composerMirrorText(value)}
      </div>
    </div>
  );
}
