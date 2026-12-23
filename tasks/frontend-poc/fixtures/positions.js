// Multibyte text before the function and identifiers inside it.
import {résumé as format} from "résumés";

function Card(entrée, prix) {
  const coût = (prix * 3) / 2;
  return format(entrée.id, coût, coût === entrée.prix);
}
