#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Deterministic, dependency-free Xcode project generation; no XcodeGen required."""
from pathlib import Path
import hashlib, json, plistlib
ROOT=Path(__file__).resolve().parents[1]
objects={}
def oid(name): return hashlib.sha256(name.encode()).hexdigest()[:24].upper()
def obj(identifier,isa,**kw):
    key=oid(identifier); objects[key]={'isa':isa,**kw}; return key
def refs(name): return {'container:RDHostApple.xcodeproj':name}
def config_list(name,settings):
    cfg=[]
    for typ in ('Debug','Release'):
        s=dict(settings)
        s.update({'SWIFT_OPTIMIZATION_LEVEL':'-Onone' if typ=='Debug' else '-O','DEBUG_INFORMATION_FORMAT':'dwarf' if typ=='Debug' else 'dwarf-with-dsym','ONLY_ACTIVE_ARCH':'YES' if typ=='Debug' else 'NO'})
        cfg.append(obj(name+typ,'XCBuildConfiguration',name=typ,buildSettings=s))
    return obj(name+'configs','XCConfigurationList',buildConfigurations=cfg,defaultConfigurationIsVisible=0,defaultConfigurationName='Release')
package=obj('package','XCLocalSwiftPackageReference',relativePath='.')
appsrc=obj('appsrc','PBXFileReference',lastKnownFileType='sourcecode.swift',path='Apps/RDHostApple/RDHostAppleApp.swift',sourceTree='<group>')
metal=obj('metalsrc','PBXFileReference',lastKnownFileType='sourcecode.metal',path='Sources/RDMetal/Resources/Windows.metal',sourceTree='<group>')
notice=obj('notice','PBXFileReference',lastKnownFileType='text',path='THIRD_PARTY_NOTICES.md',sourceTree='<group>')
licenses=obj('licenses','PBXFileReference',lastKnownFileType='folder',path='Frameworks/licenses',sourceTree='<group>')
privacy=obj('privacy','PBXFileReference',lastKnownFileType='text.xml',path='Apps/RDHostApple/PrivacyInfo.xcprivacy',sourceTree='<group>')
products=[];targets=[]
for platform in ('macOS','iOS'):
    name='RDHost-'+platform
    pkgproduct=obj(name+'dependency','XCSwiftPackageProductDependency',package=package,productName='RDAppleUI')
    bapp=obj(name+'appbuild','PBXBuildFile',fileRef=appsrc)
    bmetal=obj(name+'metalbuild','PBXBuildFile',fileRef=metal)
    blib=obj(name+'libbuild','PBXBuildFile',productRef=pkgproduct)
    bn=obj(name+'noticebuild','PBXBuildFile',fileRef=notice)
    bl=obj(name+'licensebuild','PBXBuildFile',fileRef=licenses)
    bp=obj(name+'privacybuild','PBXBuildFile',fileRef=privacy)
    phases=[obj(name+'sources','PBXSourcesBuildPhase',buildActionMask=2147483647,files=[bapp,bmetal],runOnlyForDeploymentPostprocessing=0),
            obj(name+'frameworks','PBXFrameworksBuildPhase',buildActionMask=2147483647,files=[blib],runOnlyForDeploymentPostprocessing=0),
            obj(name+'resources','PBXResourcesBuildPhase',buildActionMask=2147483647,files=[bn,bp,bl],runOnlyForDeploymentPostprocessing=0)]
    product=obj(name+'product','PBXFileReference',explicitFileType='wrapper.application',includeInIndex=0,path=name+'.app',sourceTree='BUILT_PRODUCTS_DIR'); products.append(product)
    settings={'PRODUCT_NAME':'$(TARGET_NAME)','PRODUCT_BUNDLE_IDENTIFIER':'org.example.rdhost.'+platform.lower(),
        'SWIFT_VERSION':'5.0','CLANG_ENABLE_MODULES':'YES','SWIFT_STRICT_CONCURRENCY':'minimal',
        'GENERATE_INFOPLIST_FILE':'NO','INFOPLIST_FILE':'Apps/RDHostApple/'+platform+'-Info.plist',
        'CODE_SIGN_STYLE':'Automatic','DEVELOPMENT_TEAM':'','ENABLE_USER_SCRIPT_SANDBOXING':'YES',
        'MTL_ENABLE_DEBUG_INFO':'INCLUDE_SOURCE','LD_RUNPATH_SEARCH_PATHS':['$(inherited)','@executable_path/Frameworks']}
    if platform=='macOS':
        settings.update({'SDKROOT':'macosx','SUPPORTED_PLATFORMS':'macosx','MACOSX_DEPLOYMENT_TARGET':'13.0','CODE_SIGN_ENTITLEMENTS':'Apps/RDHostApple/macOS.entitlements','ENABLE_HARDENED_RUNTIME':'YES','LD_RUNPATH_SEARCH_PATHS':['$(inherited)','@executable_path/../Frameworks']})
    else:
        settings.update({'SDKROOT':'iphoneos','SUPPORTED_PLATFORMS':'iphoneos iphonesimulator','IPHONEOS_DEPLOYMENT_TARGET':'16.0','TARGETED_DEVICE_FAMILY':'1,2','SUPPORTS_MACCATALYST':'NO','SUPPORTS_MAC_DESIGNED_FOR_IPHONE_IPAD':'NO'})
    target=obj(name,'PBXNativeTarget',name=name,productName=name,productReference=product,productType='com.apple.product-type.application',buildConfigurationList=config_list(name,settings),buildPhases=phases,buildRules=[],dependencies=[],packageProductDependencies=[pkgproduct]);targets.append(target)
    scheme=f'''<?xml version="1.0" encoding="UTF-8"?>
<Scheme LastUpgradeVersion="1600" version="1.7">
 <BuildAction parallelizeBuildables="YES" buildImplicitDependencies="YES"><BuildActionEntries>
 <BuildActionEntry buildForTesting="YES" buildForRunning="YES" buildForProfiling="YES" buildForArchiving="YES" buildForAnalyzing="YES"><BuildableReference BuildableIdentifier="primary" BlueprintIdentifier="{target}" BuildableName="{name}.app" BlueprintName="{name}" ReferencedContainer="container:RDHostApple.xcodeproj"/></BuildActionEntry>
 </BuildActionEntries></BuildAction>
 <TestAction buildConfiguration="Debug" shouldUseLaunchSchemeArgsEnv="YES"/>
 <LaunchAction buildConfiguration="Debug" selectedDebuggerIdentifier="Xcode.DebuggerFoundation.Debugger.LLDB" selectedLauncherIdentifier="Xcode.IDEFoundation.Launcher.LLDB" launchStyle="0" useCustomWorkingDirectory="NO" ignoresPersistentStateOnLaunch="NO" debugDocumentVersioning="YES" allowLocationSimulation="YES"><BuildableProductRunnable runnableDebuggingMode="0"><BuildableReference BuildableIdentifier="primary" BlueprintIdentifier="{target}" BuildableName="{name}.app" BlueprintName="{name}" ReferencedContainer="container:RDHostApple.xcodeproj"/></BuildableProductRunnable></LaunchAction>
 <ProfileAction buildConfiguration="Release" shouldUseLaunchSchemeArgsEnv="YES"/>
 <AnalyzeAction buildConfiguration="Debug"/><ArchiveAction buildConfiguration="Release" revealArchiveInOrganizer="YES"/>
</Scheme>'''
    path=ROOT/'RDHostApple.xcodeproj/xcshareddata/xcschemes'/f'{name}.xcscheme';path.parent.mkdir(parents=True,exist_ok=True);path.write_text(scheme)
prodgroup=obj('productgroup','PBXGroup',children=products,name='Products',sourceTree='<group>')
main=obj('main','PBXGroup',children=[appsrc,metal,notice,privacy,licenses,prodgroup],sourceTree='<group>')
project=obj('project','PBXProject',attributes={'LastUpgradeCheck':'1600','BuildIndependentTargetsInParallel':'YES'},buildConfigurationList=config_list('project',{'CLANG_ENABLE_MODULES':'YES','CLANG_WARN_DOCUMENTATION_COMMENTS':'YES'}),compatibilityVersion='Xcode 14.0',developmentRegion='en',hasScannedForEncodings=0,knownRegions=['en','Base'],mainGroup=main,productRefGroup=prodgroup,projectDirPath='',projectRoot='',packageReferences=[package],targets=targets)
def fmt(v,n=0):
    tab='\t'*n
    if isinstance(v,dict):return '{\n'+''.join('\t'*(n+1)+fmt(k)+' = '+fmt(val,n+1)+';\n' for k,val in v.items())+tab+'}'
    if isinstance(v,list):return '(\n'+''.join('\t'*(n+1)+fmt(a,n+1)+',\n' for a in v)+tab+')'
    if isinstance(v,int):return str(v)
    return json.dumps(v,ensure_ascii=True)
data={'archiveVersion':1,'classes':{},'objectVersion':56,'objects':objects,'rootObject':project}
(ROOT/'RDHostApple.xcodeproj/project.pbxproj').write_text('// !$*UTF8*$!\n'+fmt(data)+'\n')
base={'CFBundleDevelopmentRegion':'en','CFBundleExecutable':'$(EXECUTABLE_NAME)','CFBundleIdentifier':'$(PRODUCT_BUNDLE_IDENTIFIER)','CFBundleInfoDictionaryVersion':'6.0','CFBundleName':'RDHost','CFBundlePackageType':'APPL','CFBundleShortVersionString':'0.1.0','CFBundleVersion':'1','NSLocalNetworkUsageDescription':'Connect to the SSH server you choose on your local network.'}
for platform in ('macOS','iOS'):
    d=dict(base)
    if platform=='macOS':d.update({'LSMinimumSystemVersion':'$(MACOSX_DEPLOYMENT_TARGET)','NSPrincipalClass':'NSApplication','NSHighResolutionCapable':True,'LSApplicationCategoryType':'public.app-category.productivity'})
    else:d.update({'LSRequiresIPhoneOS':True,'UILaunchScreen':{},'UIApplicationSceneManifest':{'UIApplicationSupportsMultipleScenes':False},'UISupportedInterfaceOrientations':['UIInterfaceOrientationPortrait','UIInterfaceOrientationLandscapeLeft','UIInterfaceOrientationLandscapeRight'],'UISupportedInterfaceOrientations~ipad':['UIInterfaceOrientationPortrait','UIInterfaceOrientationPortraitUpsideDown','UIInterfaceOrientationLandscapeLeft','UIInterfaceOrientationLandscapeRight']})
    (ROOT/f'Apps/RDHostApple/{platform}-Info.plist').write_bytes(plistlib.dumps(d))
(ROOT/'Apps/RDHostApple/macOS.entitlements').write_bytes(plistlib.dumps({'com.apple.security.app-sandbox':True,'com.apple.security.network.client':True,'com.apple.security.files.user-selected.read-only':True}))
# Only own user defaults are accessed. Review dependencies and APIs again for release.
privacy_manifest={'NSPrivacyTracking':False,'NSPrivacyCollectedDataTypes':[],'NSPrivacyAccessedAPITypes':[{'NSPrivacyAccessedAPIType':'NSPrivacyAccessedAPICategoryUserDefaults','NSPrivacyAccessedAPITypeReasons':['CA92.1']},{'NSPrivacyAccessedAPIType':'NSPrivacyAccessedAPICategorySystemBootTime','NSPrivacyAccessedAPITypeReasons':['35F9.1']}]}
(ROOT/'Apps/RDHostApple/PrivacyInfo.xcprivacy').write_bytes(plistlib.dumps(privacy_manifest))
print('Generated RDHostApple.xcodeproj (macOS + iPhone/iPad targets). Apple SDK validation still required.')
