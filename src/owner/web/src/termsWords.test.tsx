// The Terms sentence on the page: the served text, each address shown as a linked word, nothing else added.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {expect,it} from 'vitest';
import {termsPieces,TermsWords} from './termsWords';

const T='https://orbit.example.invalid/terms/v1',P='https://orbit.example.invalid/privacy';
const V1={terms_url:T,privacy_url:P,
 owner_words:`By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't live in the United States and aren't there now. Terms: ${T} Privacy Policy, for your information: ${P}`};

it('the sentence shows both addresses as links, named by the words the sentence gives them, as two separate items',async()=>{
 expect(termsPieces(V1)).toEqual([
  "By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't live in the United States and aren't there now. ",
  {href:T,words:'Terms'},' · ',{href:P,words:'Privacy Policy, for your information'}]);
 let v!:ReactTestRenderer;
 await act(async()=>{v=create(<p><TermsWords terms={V1}/></p>);});
 const links=v.root.findAllByType('a');
 // Exactly two links and no other element: the page stays as quiet as it was.
 expect(links.map(a=>[a.props.href,a.children.join('')])).toEqual([[T,'Terms'],[P,'Privacy Policy, for your information']]);
 expect(v.root.findByType('p').findAll(n=>typeof n.type==='string'&&n.type!=='p'&&n.type!=='a')).toHaveLength(0);
 // The two links never run together: what is read is "… aren't there now. Terms · Privacy Policy, for your information".
 const read=(n:unknown):string=>typeof n==='string'?n:Array.isArray(n)?n.map(read).join(''):n&&typeof n==='object'?read((n as {children?:unknown}).children??''):'';
 expect(read(v.toJSON())).toBe("By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't live in the United States and aren't there now. Terms · Privacy Policy, for your information");
 // The served text, which is what is hashed and accepted, is untouched.
 expect(V1.owner_words).toContain(`Terms: ${T} Privacy Policy, for your information: ${P}`);
 // No raw web address is shown.
 expect(JSON.stringify(v.toJSON()).split(`"href":"${T}"`).join('').split(`"href":"${P}"`).join('')).not.toContain('https://');
});

it('a sentence that gives an address no name of its own shows the address as its word',()=>{
 expect(termsPieces({terms_url:T,owner_words:`Orbit's Terms (version 1): ${T}`})).toEqual(["Orbit's Terms (version 1): ",{href:T,words:'Terms'}]);
 expect(termsPieces({terms_url:T,privacy_url:P,owner_words:`Read ${P} and ${T}.`})).toEqual(['Read ',{href:P,words:'Privacy Policy'},' and ',{href:T,words:'Terms'},'.']);
 // An address the text doesn't carry: the Terms link is added at the end, the Privacy Policy is not.
 expect(termsPieces({terms_url:T,privacy_url:P,owner_words:'Orbit has Terms.'})).toEqual(['Orbit has Terms.',' ',{href:T,words:'Terms'}]);
});
