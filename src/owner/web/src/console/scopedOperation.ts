/** Async UI operations belong to one identity and one generation, including their busy lock. */
export class ScopedOperation {
 private key='';private generation=0;private locked:object|null=null;
 select(key:string){if(key!==this.key){this.key=key;this.invalidate();}}
 invalidate(){this.generation++;this.locked=null;}
 begin(){if(this.locked)return null;const ticket={key:this.key,generation:this.generation};this.locked=ticket;return ticket;}
 valid(ticket:{key:string;generation:number}){return ticket.key===this.key&&ticket.generation===this.generation;}
 finish(ticket:{key:string;generation:number}){if(this.locked!==ticket||!this.valid(ticket))return false;this.locked=null;return true;}
}
