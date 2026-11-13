import React from "react";

interface Props {
  label: string;
  onClick(): void;
}

export function Button({ label, onClick }: Props) {
  return <button onClick={onClick}>{label}</button>;
}

export const Icon = (props: Props) => <span>{props.label}</span>;
