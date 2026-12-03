// Run ONLY in an isolated Unity project containing copies of the licensed assets.
// Unity resolves prefab variants, nested instances and ModelImporter settings.
// Output contains licensed artwork and belongs outside the engine's tracked files.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;
using Object = UnityEngine.Object;

public static class ExportSynty
{
    [Serializable] public class Item {
        public int id, parent = -1;
        public string name, mesh;
        public string[] materials;
        public Vector3 position, rotation, scale;
        public bool active, castShadows, receiveShadows;
    }
    [Serializable] public class Shot {
        public string source, name;
        public List<Item> objects = new List<Item>();
        public Vector3 center, size, cameraPosition, cameraTarget, sunDirection;
        public bool hasCamera;
        public Color sky, equator, ground, sunColor;
        public float sunIntensity;
        public int renderers, omittedLods, missingMeshes, bakedSkins, particles, terrains, terrainTrees;
    }
    [Serializable] public class Manifest {
        public List<Shot> scenes = new List<Shot>();
        public List<string> approximatedMaterials = new List<string>();
        public List<string> warnings = new List<string>();
    }
    static string output;
    static Manifest manifest = new Manifest();
    static Dictionary<string, string> meshes = new Dictionary<string, string>();
    static Dictionary<string, string> materials = new Dictionary<string, string>();
    static HashSet<string> textures = new HashSet<string>();
    static string F(float x) => x.ToString("0.########", CultureInfo.InvariantCulture);
    static string Q(string s) => "\"" + s.Replace("\\", "\\\\").Replace("\"", "\\\"").Replace("\n", "\\n").Replace("\r", "\\r") + "\"";
    static string Id(string s) {
        using (var md5 = MD5.Create()) return string.Concat(md5.ComputeHash(Encoding.UTF8.GetBytes(s)).Select(b => b.ToString("x2")));
    }
    static string AssetId(Object asset) {
        if (AssetDatabase.TryGetGUIDAndLocalFileIdentifier(asset, out string guid, out long local)) return Id(guid + ":" + local);
        return Id(asset.name + ":" + asset.GetInstanceID());
    }
    static void Meta(string path, string guid, string importer) => File.WriteAllText(path + ".meta", "(guid: " + Q(guid) + ", importer: " + importer + ")\n");
    static Vector3 Flip(Vector3 p) => new Vector3(p.x, p.y, -p.z);

    public static void Run() {
        output = Environment.GetEnvironmentVariable("REIGN_SYNTY_OUTPUT");
        if (string.IsNullOrEmpty(output)) throw new Exception("Set REIGN_SYNTY_OUTPUT to a separate Reign output folder");
        foreach (string folder in new[] {"models", "materials", "textures"}) Directory.CreateDirectory(Path.Combine(output, "assets", folder));
        // Avoid importing art-package editor scripts or requiring URP to export geometry.
        var scenes = AssetDatabase.FindAssets("t:Scene", new[] {"Assets/Synty"}).Select(AssetDatabase.GUIDToAssetPath)
            .Where(p => !p.Contains("BIRP")).OrderBy(p => p, StringComparer.Ordinal).ToArray();
        foreach (string path in scenes) {
            Debug.Log("REIGN EXPORT SCENE " + path);
            var scene = EditorSceneManager.OpenScene(path, OpenSceneMode.Single);
            ExportScene(scene, path);
            SaveManifest();
        }
        // This older pack has no authored demo scene in Sail: provide an asset gallery.
        var gallery = EditorSceneManager.NewScene(NewSceneSetup.EmptyScene, NewSceneMode.Single);
        var prefabs = AssetDatabase.FindAssets("t:Prefab", new[] {"Assets/ThirdParty/PolygonPirates"})
            .Select(AssetDatabase.GUIDToAssetPath).OrderBy(p => p, StringComparer.Ordinal).ToArray();
        int index = 0;
        foreach (string path in prefabs) {
            var asset = AssetDatabase.LoadAssetAtPath<GameObject>(path);
            if (asset == null || asset.GetComponentsInChildren<Renderer>(true).Length == 0) continue;
            var go = (GameObject)PrefabUtility.InstantiatePrefab(asset);
            go.transform.position = new Vector3((index % 24) * 12, 0, (index / 24) * 12);
            index++;
        }
        ExportScene(gallery, "Assets/ThirdParty/PolygonPirates/Generated_Overview.unity");
        SaveManifest();
        Debug.Log("REIGN EXPORT COMPLETE: " + manifest.scenes.Count + " scenes; " + meshes.Count + " meshes; " + materials.Count + " materials");
    }
    static void SaveManifest() => File.WriteAllText(Path.Combine(output, "unity-export.json"), JsonUtility.ToJson(manifest, true));

    static void ExportScene(Scene scene, string source) {
        var shot = new Shot { source = source, name = Path.GetFileNameWithoutExtension(source),
            sky = RenderSettings.ambientSkyColor, equator = RenderSettings.ambientEquatorColor,
            ground = RenderSettings.ambientGroundColor, sunDirection = new Vector3(-0.4f,-1,-0.5f),
            sunColor = Color.white, sunIntensity = 1.2f };
        var roots = scene.GetRootGameObjects();
        var all = roots.SelectMany(r => r.GetComponentsInChildren<Transform>(true)).ToArray();
        var excluded = new HashSet<Renderer>();
        foreach (var group in roots.SelectMany(r => r.GetComponentsInChildren<LODGroup>(true))) {
            var lods = group.GetLODs();
            var keep = new HashSet<Renderer>(lods.Length > 0 ? lods[0].renderers : new Renderer[0]);
            foreach (var lod in lods.Skip(1)) foreach (var renderer in lod.renderers)
                if (renderer != null && !keep.Contains(renderer)) excluded.Add(renderer);
        }
        shot.omittedLods = excluded.Count;
        var ids = all.Select((t, i) => new {t, i}).ToDictionary(p => p.t, p => p.i);
        bool hasBounds = false;
        var bounds = new Bounds();
        foreach (var t in all) {
            Vector3 angles = t.localEulerAngles;
            var item = new Item {id = ids[t], parent = t.parent != null && ids.ContainsKey(t.parent) ? ids[t.parent] : -1,
                name = t.name, active = t.gameObject.activeSelf, position = Flip(t.localPosition),
                rotation = new Vector3(-angles.x, -angles.y, angles.z), scale = t.localScale};
            var renderer = t.GetComponent<Renderer>();
            var terrain = t.GetComponent<Terrain>();
            if (terrain != null && terrain.terrainData != null && terrain.enabled) {
                ExportTerrain(terrain, item); shot.terrains++; shot.terrainTrees += terrain.terrainData.treeInstanceCount;
                var terrainBounds = new Bounds(t.position + terrain.terrainData.size * 0.5f, terrain.terrainData.size);
                if (!hasBounds) {bounds=terrainBounds;hasBounds=true;} else bounds.Encapsulate(terrainBounds);
            }
            if (renderer is ParticleSystemRenderer) { shot.particles++; renderer = null; }
            if (renderer != null && renderer.enabled && !excluded.Contains(renderer)) {
                Mesh mesh = null;
                var filter = t.GetComponent<MeshFilter>();
                if (filter != null) mesh = filter.sharedMesh;
                if (renderer is SkinnedMeshRenderer skin && skin.sharedMesh != null) {
                    mesh = new Mesh {name = skin.sharedMesh.name + "_static_pose"};
                    skin.BakeMesh(mesh); shot.bakedSkins++;
                }
                if (mesh != null && mesh.vertexCount > 0) {
                    ExportRenderMesh(mesh, renderer.sharedMaterials, item);
                    item.castShadows = renderer.shadowCastingMode != UnityEngine.Rendering.ShadowCastingMode.Off;
                    item.receiveShadows = renderer.receiveShadows;
                    shot.renderers++;
                    // Water/sky cards otherwise dwarf the useful scene framing.
                    if (t.gameObject.activeInHierarchy && renderer.bounds.size.magnitude < 600 &&
                        !t.name.ToLowerInvariant().Contains("water") && !t.name.ToLowerInvariant().Contains("sky")) {
                        if (!hasBounds) {bounds = renderer.bounds; hasBounds = true;}
                        else bounds.Encapsulate(renderer.bounds);
                    }
                } else shot.missingMeshes++;
            }
            shot.objects.Add(item);
        }
        shot.center = Flip(bounds.center); shot.size = bounds.size;
        var camera = all.Select(t => t.GetComponent<Camera>()).FirstOrDefault(c => c != null && c.enabled && c.gameObject.activeInHierarchy);
        if (camera != null) {
            shot.hasCamera = true; shot.cameraPosition = Flip(camera.transform.position);
            shot.cameraTarget = Flip(camera.transform.position + camera.transform.forward * 20);
        }
        var sun = all.Select(t => t.GetComponent<Light>()).FirstOrDefault(l => l != null && l.type == LightType.Directional && l.enabled && l.gameObject.activeInHierarchy);
        if (sun != null) {shot.sunDirection = Flip(sun.transform.forward);shot.sunColor = sun.color;shot.sunIntensity = sun.intensity;}
        manifest.scenes.Add(shot);
    }

    static readonly Dictionary<Texture2D,Color[]> readablePixels = new Dictionary<Texture2D,Color[]>();
    static Color[] Readable(Texture2D texture) {
        if (readablePixels.TryGetValue(texture,out var pixels)) return pixels;
        var importer=AssetImporter.GetAtPath(AssetDatabase.GetAssetPath(texture)) as TextureImporter;
        if (importer != null && !texture.isReadable) {
            importer.isReadable=true; importer.textureCompression=TextureImporterCompression.Uncompressed;
            importer.SaveAndReimport();
        }
        pixels=texture.GetPixels();readablePixels[texture]=pixels;return pixels;
    }
    static void ExportTerrain(Terrain terrain, Item item) {
        var data=terrain.terrainData;
        int n=Math.Min(257,data.heightmapResolution);
        var vertices=new Vector3[n*n];var uv=new Vector2[n*n];var triangles=new int[(n-1)*(n-1)*6];
        for(int z=0;z<n;z++) for(int x=0;x<n;x++) {
            float u=(float)x/(n-1),v=(float)z/(n-1);int i=z*n+x;
            vertices[i]=new Vector3(u*data.size.x,data.GetInterpolatedHeight(u,v),v*data.size.z);uv[i]=new Vector2(u,v);
        }
        int at=0;
        for(int z=0;z<n-1;z++) for(int x=0;x<n-1;x++) {
            int i=z*n+x;
            foreach(int index in new[]{i,i+n,i+1,i+1,i+n,i+n+1}) triangles[at++]=index;
        }
        var mesh=new Mesh {name=data.name+"_terrain",indexFormat=UnityEngine.Rendering.IndexFormat.UInt32};
        mesh.vertices=vertices;mesh.uv=uv;mesh.triangles=triangles;mesh.RecalculateNormals();
        item.mesh=ExportMesh(mesh);item.castShadows=true;item.receiveShadows=true;
        string guid=Id(AssetId(data)+":terrain-albedo"),matGuid=Id(guid+":material");
        string imagePath=Path.Combine(output,"assets/textures",guid+".png");
        if(!File.Exists(imagePath)) {
            int size=1024;var pixels=new Color[size*size];var layers=data.terrainLayers;
            var splat=data.GetAlphamaps(0,0,data.alphamapWidth,data.alphamapHeight);
            var layerPixels=layers.Select(l=>l != null && l.diffuseTexture != null ? Readable(l.diffuseTexture) : null).ToArray();
            for(int y=0;y<size;y++) for(int x=0;x<size;x++) {
                float u=(float)x/(size-1),v=(float)y/(size-1);Color color=Color.black;
                for(int l=0;l<layers.Length;l++) {
                    float weight=splat[Math.Min(data.alphamapHeight-1,(int)(v*data.alphamapHeight)),Math.Min(data.alphamapWidth-1,(int)(u*data.alphamapWidth)),l];
                    if(weight<0.001f) continue;
                    Color sample=new Color(0.45f,0.5f,0.3f);
                    if(layerPixels[l]!=null) {
                        var layer=layers[l];var texture=layer.diffuseTexture;
                        int tx=Mathf.FloorToInt(Mathf.Repeat((u*data.size.x+layer.tileOffset.x)/Mathf.Max(0.01f,layer.tileSize.x),1)*texture.width);
                        int ty=Mathf.FloorToInt(Mathf.Repeat((v*data.size.z+layer.tileOffset.y)/Mathf.Max(0.01f,layer.tileSize.y),1)*texture.height);
                        sample=layerPixels[l][ty*texture.width+tx];
                    }
                    color+=sample*weight;
                }
                color.a=1;pixels[y*size+x]=color;
            }
            var baked=new Texture2D(size,size,TextureFormat.RGBA32,false);baked.SetPixels(pixels);baked.Apply();
            File.WriteAllBytes(imagePath,baked.EncodeToPNG());Object.DestroyImmediate(baked);
            Meta(imagePath,guid,"Texture((density: 1, max_size: 1024))");
        }
        string matPath=Path.Combine(output,"assets/materials",matGuid+".material.ron");
        File.WriteAllText(matPath,"(base_map: "+Q(guid)+", smoothness: 0.05)\n");Meta(matPath,matGuid,"Material");
        item.materials=new[]{matGuid};
    }

    static void ExportRenderMesh(Mesh mesh, Material[] source, Item item) {
        var groups=new List<int[]>();var assigned=new List<string>();var suffix=new StringBuilder();
        var colors=mesh.colors;
        for(int sub=0;sub<mesh.subMeshCount;sub++) {
            if(mesh.GetTopology(sub)!=MeshTopology.Triangles) continue;
            var material=source.Length>0 ? source[Math.Min(sub,source.Length-1)] : null;
            bool foliage=false;
            if(material!=null) using(var so=new SerializedObject(material)) foliage=Saved(so,"m_TexEnvs").ContainsKey("_Leaf_Texture");
            var indices=mesh.GetTriangles(sub);
            if(foliage && colors.Length==mesh.vertexCount) {
                // PNB_Core/Foliage selects Leaf when vertex blue > 0.5, Trunk otherwise.
                var leaf=new List<int>();var trunk=new List<int>();
                for(int i=0;i<indices.Length;i+=3) {
                    var into=(colors[indices[i]].b+colors[indices[i+1]].b+colors[indices[i+2]].b)/3>0.5f ? leaf : trunk;
                    into.Add(indices[i]);into.Add(indices[i+1]);into.Add(indices[i+2]);
                }
                foreach(var part in new[]{"Leaf","Trunk"}) {
                    var triangles=part=="Leaf"?leaf:trunk;
                    if(triangles.Count==0) continue;
                    groups.Add(triangles.ToArray());assigned.Add(ExportMaterial(material,part));
                }
                suffix.Append("F");
            } else {
                if(indices.Length>0) {groups.Add(indices);assigned.Add(ExportMaterial(material,foliage?"Leaf":""));}
                suffix.Append("S");
            }
        }
        item.mesh=ExportMesh(mesh,groups,suffix.ToString());item.materials=assigned.ToArray();
    }
    static string ExportMesh(Mesh mesh, List<int[]> groups=null, string suffix="") {
        string key=mesh.GetInstanceID()+":"+suffix;
        if (meshes.TryGetValue(key, out string cached)) return cached;
        string guid = Id(AssetId(mesh)+":"+suffix), path = Path.Combine(output, "assets/models", guid + ".obj");
        if(groups==null) groups=Enumerable.Range(0,mesh.subMeshCount).Where(s=>mesh.GetTopology(s)==MeshTopology.Triangles).Select(mesh.GetTriangles).ToList();
        var vertices = mesh.vertices; var normals = mesh.normals; var uv = mesh.uv;
        using (var w = new StreamWriter(path)) {
            w.WriteLine("# " + mesh.name);
            foreach (var v in vertices) w.WriteLine("v " + F(v.x) + " " + F(v.y) + " " + F(-v.z));
            foreach (var v in uv) w.WriteLine("vt " + F(v.x) + " " + F(v.y));
            foreach (var v in normals) w.WriteLine("vn " + F(v.x) + " " + F(v.y) + " " + F(-v.z));
            Func<int,string> corner = i => {string n = (i+1).ToString(); return n + "/" + (uv.Length == vertices.Length ? n : "") + "/" + (normals.Length == vertices.Length ? n : "");};
            for (int sub = 0; sub < groups.Count; sub++) {
                w.WriteLine("usemtl slot_" + sub);
                var indices = groups[sub];
                for (int i=0; i<indices.Length; i+=3) w.WriteLine("f " + corner(indices[i]) + " " + corner(indices[i+2]) + " " + corner(indices[i+1]));
            }
        }
        Meta(path, guid, "Mesh"); meshes[key] = guid; return guid;
    }

    static Dictionary<string,SerializedProperty> Saved(SerializedObject so, string field) {
        var result = new Dictionary<string,SerializedProperty>();
        var array = so.FindProperty("m_SavedProperties." + field);
        if (array == null) return result;
        for (int i=0;i<array.arraySize;i++) {var p=array.GetArrayElementAtIndex(i);result[p.FindPropertyRelative("first").stringValue]=p.FindPropertyRelative("second");}
        return result;
    }
    static string ExportTexture(Texture texture) {
        if (texture == null) return new string('0',32);
        string original = AssetDatabase.GetAssetPath(texture);
        if (string.IsNullOrEmpty(original) || !File.Exists(original)) return new string('0',32);
        string guid = AssetId(texture), ext = Path.GetExtension(original).ToLowerInvariant();
        if (textures.Contains(guid)) return guid;
        string path = Path.Combine(output,"assets/textures",guid + (ext == ".png" || ext == ".jpg" || ext == ".jpeg" ? ext : ".png"));
        if (ext == ".png" || ext == ".jpg" || ext == ".jpeg") File.Copy(original,path,true);
        else {
            var importer = AssetImporter.GetAtPath(original) as TextureImporter;
            if (importer == null) {manifest.warnings.Add("Cannot decode texture: " + original);return new string('0',32);}
            importer.isReadable=true;importer.textureCompression=TextureImporterCompression.Uncompressed;
            importer.textureType=TextureImporterType.Default;importer.SaveAndReimport();
            File.WriteAllBytes(path,AssetDatabase.LoadAssetAtPath<Texture2D>(original).EncodeToPNG());
        }
        Meta(path,guid,"Texture((density: 1, max_size: 1024))"); textures.Add(guid); return guid;
    }
    static string ExportMaterial(Material material, string part="") {
        if (material == null) return new string('0',32);
        string key=material.GetInstanceID()+":"+part;
        if (materials.TryGetValue(key, out string cached)) return cached;
        string guid = part==""?AssetId(material):Id(AssetId(material)+":"+part), path = Path.Combine(output,"assets/materials",guid+".material.ron");
        using (var so = new SerializedObject(material)) {
            var tex = Saved(so,"m_TexEnvs");var floats=Saved(so,"m_Floats");var colors=Saved(so,"m_Colors");
            Func<string[],SerializedProperty> texture = keys => keys.Where(tex.ContainsKey).Select(k=>tex[k]).FirstOrDefault(p=>p.FindPropertyRelative("m_Texture").objectReferenceValue != null);
            Func<string[],float,float> number = (keys, fallback) => keys.Where(floats.ContainsKey).Select(k=>floats[k].floatValue).DefaultIfEmpty(fallback).First();
            Func<string[],Color,Color> color = (keys, fallback) => keys.Where(colors.ContainsKey).Select(k=>colors[k].colorValue).DefaultIfEmpty(fallback).First();
            var albedo = texture(part!=""?new[]{"_"+part+"_Texture"}:new[]{"_BaseMap","_Base_Texture","_Albedo_Map","_MainTex","_Main_Texture","_Texture","_Triplanar_Texture_Side"});
            var tint = color(part!=""?new[]{"_"+part+"_Base_Color"}:new[]{"_BaseColor","_Base_Color","_Color","_Color_Tint"},Color.white);
            bool water = material.name.ToLowerInvariant().Contains("water");
            if (water) tint=color(new[]{"_Deep_Color","_Water_Deep_Color","_Water_Far_Color"},new Color(0.05f,0.42f,0.5f,1));
            Func<float,int> b = value => Mathf.RoundToInt(Mathf.Clamp01(value)*255);
            var emission=color(new[]{"_EmissionColor","_Emission_Color"},Color.black);
            float strength=Mathf.Max(1,Mathf.Max(emission.r,Mathf.Max(emission.g,emission.b)));
            var data = new StringBuilder("(\n");
            data.AppendLine("base_color: ("+b(tint.r)+","+b(tint.g)+","+b(tint.b)+",255),");
            data.AppendLine("metallic: "+F(number(new[]{"_"+part+"_Metallic","_Metallic"},0))+", smoothness: "+F(number(new[]{"_"+part+"_Smoothness","_Smoothness","_Glossiness"},0.2f))+",");
            data.AppendLine("double_sided: true,");
            float clip=number(new[]{"_Alpha_Clip_Threshold"},0);
            if (clip<=0 && number(new[]{"_AlphaClip"},0)>0) clip=number(new[]{"_Cutoff"},0.5f);
            if(part=="Trunk") clip=0;
            data.AppendLine("alpha_clip: "+F(clip)+",");
            if (albedo!=null && !water) {
                var scale=albedo.FindPropertyRelative("m_Scale").vector2Value;
                var offset=albedo.FindPropertyRelative("m_Offset").vector2Value;
                if(part!="") {
                    var st=color(new[]{"_"+part+"_Tiling"},new Color(1,1,0,0));scale=new Vector2(st.r,st.g);
                    var off=color(new[]{"_"+part+"_Offset"},Color.clear);offset=new Vector2(off.r,off.g);
                }
                data.AppendLine("base_map: "+Q(ExportTexture(albedo.FindPropertyRelative("m_Texture").objectReferenceValue as Texture))+",");
                data.AppendLine("tiling: ("+F(scale.x)+","+F(scale.y)+"), offset: ("+F(offset.x)+","+F(1-scale.y-offset.y)+"),");
            }
            foreach (var spec in new[]{
                new[]{"normal_map","_"+part+"_Normal","_BumpMap","_Normal_Map","_Normal_Texture"},
                new[]{"metallic_map","_MetallicGlossMap","_Metallic_Smoothness_Texture"},
                new[]{"occlusion_map","_OcclusionMap","_AO_Texture"},
                new[]{"emission_map","_EmissionMap","_Emission_Map","_Emission_Texture"}}) {
                var p=texture(spec.Skip(1).ToArray());
                if(p!=null && !water) data.AppendLine(spec[0]+": "+Q(ExportTexture(p.FindPropertyRelative("m_Texture").objectReferenceValue as Texture))+",");
            }
            data.AppendLine("emission: ("+b(emission.r/strength)+","+b(emission.g/strength)+","+b(emission.b/strength)+"), emission_intensity: "+F(strength)+",");
            data.AppendLine(")"); File.WriteAllText(path,data.ToString());
            // Custom graph effects (wind, triplanar blending, foam, etc.) are not shader translations.
            manifest.approximatedMaterials.Add(AssetDatabase.GetAssetPath(material));
        }
        Meta(path,guid,"Material");materials[key]=guid;return guid;
    }
}
