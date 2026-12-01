import { createContext } from "react";

/** id da aba onde o componente está (marca alterações não gravadas na aba) */
export const TabIdContext = createContext<number | null>(null);
