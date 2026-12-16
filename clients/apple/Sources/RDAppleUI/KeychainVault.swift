// SPDX-License-Identifier: Apache-2.0
import Foundation
import Security
public enum KeychainVault {
    private static let service="org.rdhost.apple"
    public static func read(_ account:String)throws->Data? {
        let q:[String:Any]=[kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccount as String:account,kSecReturnData as String:true,kSecMatchLimit as String:kSecMatchLimitOne]
        var item:CFTypeRef?;let rc=SecItemCopyMatching(q as CFDictionary,&item)
        if rc==errSecItemNotFound{return nil};guard rc==errSecSuccess else{throw NSError(domain:NSOSStatusErrorDomain,code:Int(rc))};return item as? Data
    }
    public static func write(_ account:String,_ data:Data)throws {
        let q:[String:Any]=[kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccount as String:account]
        let attributes:[String:Any]=[kSecValueData as String:data,kSecAttrAccessible as String:kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        let rc=SecItemUpdate(q as CFDictionary,attributes as CFDictionary)
        if rc==errSecItemNotFound {var add=q;attributes.forEach{add[$0.key]=$0.value};let status=SecItemAdd(add as CFDictionary,nil);guard status==errSecSuccess else{throw NSError(domain:NSOSStatusErrorDomain,code:Int(status))}}
        else if rc != errSecSuccess{throw NSError(domain:NSOSStatusErrorDomain,code:Int(rc))}
    }
    public static func delete(_ account:String) {SecItemDelete([kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccount as String:account] as CFDictionary)}
}
